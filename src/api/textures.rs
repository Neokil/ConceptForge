//! The Texture-Improver: upscale or refine the base-color texture of a character rig or object model.
use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    body::Bytes,
    extract::{Multipart, Path, State},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{ApiError, ApiResult, AppStateRef};
use crate::{
    db, generation, output,
    providers::{ImageProvider, WaitResult, comfyui::ComfyUi, modly::Modly},
    settings, workflow,
};

struct TextureTarget {
    entry_id: i64,
    iteration_id: i64,
    folder: PathBuf,
    filename: String,
}

async fn target(state: &AppStateRef, kind: &str, id: i64) -> ApiResult<TextureTarget> {
    let found: Option<(i64, i64, String)> = match kind {
        "character" => {
            sqlx::query_as(
                "SELECT i.id, i.entry_id, a.filename FROM character_outputs a
                 JOIN jobs j ON j.id=a.job_id JOIN iterations i ON i.id=j.iteration_id
                 WHERE a.id=? AND a.kind='rig' AND a.filename IS NOT NULL",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await?
        }
        "object" => {
            sqlx::query_as(
                "SELECT i.id, i.entry_id, m.filename FROM model_revisions m
                 JOIN images img ON img.id=m.image_id JOIN iterations i ON i.id=img.iteration_id
                 WHERE m.id=? AND m.filename IS NOT NULL",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await?
        }
        _ => return Err(ApiError::bad_request("unknown model kind")),
    };
    let (iteration_id, entry_id, filename) = found.ok_or_else(|| ApiError::not_found("model"))?;
    let entry = db::entry(&state.db, entry_id)
        .await?
        .ok_or_else(|| ApiError::not_found("entry"))?;
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let folder = generation::entry_path(&settings::load(&state.db).await?, &concept, &entry)?;
    Ok(TextureTarget {
        entry_id,
        iteration_id,
        folder,
        filename,
    })
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct ListedModel {
    kind: String,
    id: i64,
    entry_id: i64,
    collection: String,
    entry: String,
    label: String,
    filename: String,
    has_backup: bool,
    /// A small image of the model's source, if there is one.
    preview: Option<String>,
}

/// Every character rig and object model that has a GLB the Texture-Improver can open.
async fn listed(db: &sqlx::SqlitePool) -> sqlx::Result<Vec<ListedModel>> {
    sqlx::query_as(
        "SELECT 'character' AS kind, a.id AS id, e.id AS entry_id, c.name AS collection, e.title AS entry,
                'Rig' || CASE WHEN a.approved THEN ' (approved)' ELSE '' END AS label,
                a.filename AS filename,
                EXISTS(SELECT 1 FROM texture_backups t WHERE t.kind='character' AND t.model_id=a.id) AS has_backup,
                (SELECT '/api/images/' || img.id FROM images img JOIN iterations it ON it.id=img.iteration_id
                  WHERE it.entry_id=i.entry_id AND img.selected AND img.status='done'
                  ORDER BY it.number DESC, img.variant LIMIT 1) AS preview
         FROM character_outputs a JOIN jobs j ON j.id=a.job_id JOIN iterations i ON i.id=j.iteration_id
         JOIN entries e ON e.id=i.entry_id JOIN concepts c ON c.id=e.concept_id
         WHERE a.kind='rig' AND a.filename IS NOT NULL
         UNION ALL
         SELECT 'object', m.id, e.id, c.name, e.title,
                'Image ' || img.variant || ' · model ' || m.number || CASE WHEN m.approved THEN ' (approved)' ELSE '' END,
                m.filename,
                EXISTS(SELECT 1 FROM texture_backups t WHERE t.kind='object' AND t.model_id=m.id),
                '/api/images/' || img.id
         FROM model_revisions m JOIN images img ON img.id=m.image_id AND NOT img.models_discarded
         JOIN iterations i ON i.id=img.iteration_id JOIN entries e ON e.id=i.entry_id
         JOIN concepts c ON c.id=e.concept_id
         WHERE m.filename IS NOT NULL
         ORDER BY 4, 5, 1, 2",
    )
    .fetch_all(db)
    .await
}

pub async fn list(State(state): State<AppStateRef>) -> ApiResult<Json<Vec<ListedModel>>> {
    Ok(Json(listed(&state.db).await?))
}

#[derive(Default)]
struct Inputs {
    image: Option<Bytes>,
    mask: Option<Bytes>,
    prompt: String,
    strength: Option<f64>,
    scale: Option<u32>,
    image_index: Option<usize>,
    revision: Option<String>,
}

async fn inputs(mut multipart: Multipart) -> ApiResult<Inputs> {
    let mut input = Inputs::default();
    while let Some(field) = multipart.next_field().await? {
        match field.name() {
            Some("image") => input.image = Some(field.bytes().await?),
            Some("mask") => input.mask = Some(field.bytes().await?),
            Some("prompt") => input.prompt = field.text().await?,
            Some("strength") => input.strength = field.text().await?.parse().ok(),
            Some("scale") => input.scale = field.text().await?.parse().ok(),
            Some("image_index") => input.image_index = field.text().await?.parse().ok(),
            Some("revision") => input.revision = Some(field.text().await?),
            _ => {}
        }
    }
    Ok(input)
}

/// Largest texture side accepted; most GPUs cannot load more.
const MAX_SIDE: u32 = 8192;

fn png_dimensions(bytes: &[u8]) -> ApiResult<(u32, u32)> {
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Err(ApiError::bad_request("expected a PNG texture"));
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(ApiError::bad_request(
            "texture dimensions must be between 1 and 8192 pixels",
        ));
    }
    Ok((width, height))
}

pub async fn refine(
    State(state): State<AppStateRef>,
    Path((kind, id)): Path<(String, i64)>,
    multipart: Multipart,
) -> ApiResult<Json<Value>> {
    target(&state, &kind, id).await?;
    let input = inputs(multipart).await?;
    let image = input
        .image
        .ok_or_else(|| ApiError::bad_request("no reference crop"))?;
    let mask = input
        .mask
        .ok_or_else(|| ApiError::bad_request("no region mask"))?;
    let size = png_dimensions(&image)?;
    if size != png_dimensions(&mask)?
        || size.0 > 1024
        || size.1 > 1024
        || size.0 % 16 != 0
        || size.1 % 16 != 0
    {
        return Err(ApiError::bad_request(
            "the crop and mask must have matching dimensions, divisible by 16 and at most 1024 pixels",
        ));
    }
    if input.prompt.chars().count() > 2000 {
        return Err(ApiError::bad_request(
            "texture prompts can have up to 2000 characters",
        ));
    }
    let _gpu = state.gpu.lock().await;
    let comfy = texture_provider(&state).await?;
    let result = async {
        let id = uuid::Uuid::new_v4().simple();
        let reference = comfy.upload_reference(format!("texture-{id}.png"), image.to_vec()).await?;
        let mask = comfy.upload_reference(format!("texture-mask-{id}.png"), mask.to_vec()).await?;
        let prompt = format!("Refine the selected surface with crisp fine texture details. Preserve the subject's identity, shape, camera, scale, color palette and illustration style. Use flat material colors without adding hard shadows, light glare, text outside the selection, or scenery. {}", input.prompt.trim());
        let mut images = Vec::new();
        for _ in 0..3 {
            let graph = workflow::texture_patch(&reference, &mask, prompt.clone(), rand::random::<u32>().into())?;
            images.push(STANDARD.encode(run(&comfy, &graph).await?));
        }
        Ok::<_, anyhow::Error>(Json(json!({"images": images})))
    }.await;
    free(&comfy).await;
    Ok(result?)
}

pub async fn upscale(
    State(state): State<AppStateRef>,
    Path((kind, id)): Path<(String, i64)>,
    multipart: Multipart,
) -> ApiResult<Json<Value>> {
    target(&state, &kind, id).await?;
    let input = inputs(multipart).await?;
    let image = input
        .image
        .ok_or_else(|| ApiError::bad_request("no texture"))?;
    let (width, height) = png_dimensions(&image)?;
    let scale = input.scale.unwrap_or(2);
    if !matches!(scale, 2 | 4) {
        return Err(ApiError::bad_request("upscale by 2 or 4 times"));
    }
    if width.max(height) * scale > MAX_SIDE {
        return Err(ApiError::bad_request(format!(
            "a {scale}x upscale of this texture would exceed {MAX_SIDE} pixels"
        )));
    }
    let strength = input.strength.unwrap_or(0.55);
    if !(0.0..=1.0).contains(&strength) {
        return Err(ApiError::bad_request(
            "upscale strength must be between 0 and 1",
        ));
    }
    let _gpu = state.gpu.lock().await;
    let comfy = texture_provider(&state).await?;
    let result = async {
        let id = uuid::Uuid::new_v4().simple();
        let image = comfy
            .upload_reference(format!("atlas-{id}.png"), image.to_vec())
            .await?;
        let bytes = run(
            &comfy,
            &workflow::texture_upscale(&image, width * scale, height * scale, strength),
        )
        .await?;
        Ok::<_, anyhow::Error>(Json(json!({"images": [STANDARD.encode(bytes)]})))
    }
    .await;
    free(&comfy).await;
    Ok(result?)
}

async fn texture_provider(state: &AppStateRef) -> Result<ComfyUi> {
    let settings = settings::load(&state.db).await?;
    if let Err(error) = Modly::new(settings.modly.http_url()).unload().await {
        tracing::warn!("could not release Modly memory before texture editing: {error:#}");
    }
    Ok(ComfyUi::new(&settings.comfyui))
}

async fn run(comfy: &ComfyUi, graph: &Value) -> Result<Vec<u8>> {
    let id = comfy.submit(graph).await?;
    match tokio::time::timeout(Duration::from_secs(600), comfy.wait(&id, &mut |_| {})).await {
        Ok(Ok(WaitResult::Done(image))) => Ok(image.bytes),
        Ok(Ok(WaitResult::Lost)) => anyhow::bail!("ComfyUI lost the texture generation"),
        Ok(Err(error)) => Err(error),
        Err(_) => {
            let _ = comfy.cancel(&id).await;
            anyhow::bail!("ComfyUI texture generation timed out");
        }
    }
}

async fn free(comfy: &ComfyUi) {
    if let Err(error) = comfy.free_memory().await {
        tracing::warn!("could not release ComfyUI memory after texture editing: {error:#}");
    }
}

pub async fn apply(
    State(state): State<AppStateRef>,
    Path((kind, id)): Path<(String, i64)>,
    multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let target = target(&state, &kind, id).await?;
    let input = inputs(multipart).await?;
    if input.revision.as_deref() != Some(&target.filename) {
        return Err(ApiError::conflict(
            "this model changed; reopen the texture editor",
        ));
    }
    let image = input
        .image
        .ok_or_else(|| ApiError::bad_request("no texture"))?;
    let image_index = input
        .image_index
        .ok_or_else(|| ApiError::bad_request("no texture index"))?;
    png_dimensions(&image)?;
    let before = tokio::fs::read(target.folder.join(&target.filename)).await?;
    let bytes = replace_base_color(&before, image_index, &image)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let filename = format!("{kind}-{id}-texture-{}.glb", uuid::Uuid::new_v4().simple());
    let path = target.folder.join(&filename);
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        "INSERT OR IGNORE INTO texture_backups (kind, model_id, filename) VALUES (?, ?, ?)",
    )
    .bind(&kind)
    .bind(id)
    .bind(&target.filename)
    .execute(&mut *tx)
    .await?;
    set_filename(&mut tx, &kind, id, &filename, &target.filename).await?;
    output::write_atomic(&path, &bytes)?;
    if let Err(error) = tx.commit().await {
        let _ = output::remove_file(&path);
        return Err(error.into());
    }
    state.emit(target.entry_id).await;
    if let Err(error) = generation::write_metadata(&state, target.iteration_id).await {
        tracing::warn!("could not write texture revision metadata: {error:#}");
    }
    Ok(Json(json!({"filename": filename})))
}

async fn set_filename(
    tx: &mut sqlx::SqliteConnection,
    kind: &str,
    id: i64,
    filename: &str,
    expected: &str,
) -> ApiResult<()> {
    let sql = if kind == "character" {
        "UPDATE character_outputs SET filename=? WHERE id=? AND filename=?"
    } else {
        "UPDATE model_revisions SET filename=? WHERE id=? AND filename=?"
    };
    let changed = sqlx::query(sql)
        .bind(filename)
        .bind(id)
        .bind(expected)
        .execute(tx)
        .await?
        .rows_affected();
    if changed != 1 {
        return Err(ApiError::conflict(
            "this model changed; reload the Texture-Improver",
        ));
    }
    Ok(())
}

/// Restores the model file the texture was first changed from.
pub async fn revert(
    State(state): State<AppStateRef>,
    Path((kind, id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let target = target(&state, &kind, id).await?;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let original: String =
        sqlx::query_scalar("SELECT filename FROM texture_backups WHERE kind=? AND model_id=?")
            .bind(&kind)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::not_found("original texture"))?;
    if !target.folder.join(&original).is_file() {
        return Err(ApiError::not_found("original model file"));
    }
    set_filename(&mut tx, &kind, id, &original, &target.filename).await?;
    sqlx::query("DELETE FROM texture_backups WHERE kind=? AND model_id=?")
        .bind(&kind)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.emit(target.entry_id).await;
    Ok(Json(json!({"filename": original})))
}

const JSON: &[u8] = b"JSON";
const BIN: &[u8] = b"BIN\0";

fn chunk_length(bytes: &[u8], offset: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .context("invalid GLB chunk")?
            .try_into()?,
    ) as usize)
}

fn replace_base_color(glb: &[u8], image: usize, png: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        glb.starts_with(b"glTF\x02\0\0\0") && chunk_length(glb, 8)? == glb.len(),
        "expected a GLB 2.0 model"
    );
    let json_end = 20 + chunk_length(glb, 12)?;
    ensure!(
        glb.get(16..20) == Some(JSON) && glb.get(json_end + 4..json_end + 8) == Some(BIN),
        "the GLB needs embedded texture data"
    );
    let mut graph: Value =
        serde_json::from_slice(glb.get(20..json_end).context("invalid GLB JSON")?)?;
    ensure!(
        graph["images"].get(image).is_some()
            && graph["materials"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|material| {
                    material["pbrMetallicRoughness"]["baseColorTexture"]["index"]
                        .as_u64()
                        .is_some_and(|texture| {
                            graph["textures"][texture as usize]["source"].as_u64()
                                == Some(image as u64)
                        })
                }),
        "the selected image is not an editable base-color texture"
    );

    let buf_start = json_end + 8;
    let buf_end = buf_start + chunk_length(glb, json_end)?;
    let data = glb.get(buf_start..buf_end).context("invalid GLB buffer")?;
    let size = graph["buffers"][0]["byteLength"]
        .as_u64()
        .context("missing GLB buffer size")? as usize;
    ensure!(size <= data.len(), "invalid GLB buffer size");
    let views = graph["bufferViews"]
        .as_array_mut()
        .context("missing GLB buffer views")?;
    let offset = size.next_multiple_of(4);
    let index = views.len();
    views.push(json!({"buffer":0, "byteOffset":offset, "byteLength":png.len()}));
    graph["buffers"][0]["byteLength"] = json!(offset + png.len());
    let texture = graph["images"][image]
        .as_object_mut()
        .context("invalid GLB image")?;
    texture.remove("uri");
    texture.insert("bufferView".into(), json!(index));
    texture.insert("mimeType".into(), json!("image/png"));

    let mut header = serde_json::to_vec(&graph)?;
    header.resize(header.len().next_multiple_of(4), b' ');
    let bin_size = (offset + png.len()).next_multiple_of(4);
    let extensions = &glb[buf_end..];
    let total = 28 + header.len() + bin_size + extensions.len();
    let mut result = Vec::with_capacity(total);
    result.extend_from_slice(&glb[..8]);
    result.extend_from_slice(&u32::try_from(total)?.to_le_bytes());
    result.extend_from_slice(&u32::try_from(header.len())?.to_le_bytes());
    result.extend_from_slice(JSON);
    result.extend_from_slice(&header);
    result.extend_from_slice(&u32::try_from(bin_size)?.to_le_bytes());
    result.extend_from_slice(BIN);
    result.extend_from_slice(&data[..size]);
    result.resize(28 + header.len() + offset, 0);
    result.extend_from_slice(png);
    result.resize(28 + header.len() + bin_size, 0);
    result.extend_from_slice(extensions);
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn lists_character_rigs_and_object_models() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        assert!(super::listed(&db).await.unwrap().is_empty());
    }

    use super::*;

    fn glb(graph: Value, bin: &[u8]) -> Vec<u8> {
        let mut json = serde_json::to_vec(&graph).unwrap();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut bin = bin.to_vec();
        bin.resize(bin.len().next_multiple_of(4), 0);
        let total = 28 + json.len() + bin.len();
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend((total as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(JSON);
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(BIN);
        out.extend(bin);
        out
    }

    #[test]
    fn replaces_only_the_base_color_image_and_keeps_buffers() {
        let model = glb(
            json!({
                "buffers": [{"byteLength": 6}],
                "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 3}, {"buffer": 0, "byteOffset": 3, "byteLength": 3}],
                "images": [{"bufferView": 0, "mimeType": "image/png"}, {"bufferView": 1, "mimeType": "image/png"}],
                "textures": [{"source": 0}, {"source": 1}],
                "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]
            }),
            b"abcdef",
        );
        let edited = replace_base_color(&model, 0, b"NEWPNG").unwrap();
        assert_eq!(chunk_length(&edited, 8).unwrap(), edited.len());
        let json_end = 20 + chunk_length(&edited, 12).unwrap();
        let graph: Value = serde_json::from_slice(&edited[20..json_end]).unwrap();
        let view = &graph["bufferViews"][2];
        let start = json_end + 8 + view["byteOffset"].as_u64().unwrap() as usize;
        assert_eq!(&edited[start..start + 6], b"NEWPNG");
        assert_eq!(graph["images"][0]["bufferView"], 2);
        assert_eq!(graph["images"][1]["bufferView"], 1);
        assert_eq!(&edited[json_end + 8..json_end + 14], b"abcdef");
        assert!(replace_base_color(&model, 1, b"x").is_err());
    }
}
