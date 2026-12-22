use std::{path::Path, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{
    AppState,
    character::{self, CharacterAngle, CharacterModelMode, CharacterOutput, CharacterOutputKind},
    db::{self, Iteration, Job, JobStatus, JobStep},
    generation::{self, EffectiveConfig},
    output,
    providers::{
        ImageProvider, WaitResult,
        comfyui::ComfyUi,
        modly::{Modly, RunStatus},
    },
    settings,
    workflow::{self, GenerationParams},
};

/// Pixal3D generation resolution. 1536 never finished on a low-VRAM GPU, so 1024 is the default.
fn pixal3d_resolution() -> u32 {
    std::env::var("CONCEPTFORGE_PIXAL3D_RESOLUTION")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| matches!(value, 1024 | 1536))
        .unwrap_or(1024)
}

/// UniRig skeleton prior; set CONCEPTFORGE_UNIRIG_PROFILE=articulationxl for UniRig's default.
fn unirig_profile() -> String {
    std::env::var("CONCEPTFORGE_UNIRIG_PROFILE")
        .ok()
        .filter(|value| matches!(value.as_str(), "articulationxl" | "vroid"))
        .unwrap_or_else(|| "vroid".into())
}

pub fn bridge_config() -> Result<(reqwest::Url, String)> {
    let mut url = reqwest::Url::parse(&std::env::var("CONCEPTFORGE_CHARACTER_BRIDGE").context(
        "set CONCEPTFORGE_CHARACTER_BRIDGE to the character companion on the Modly host",
    )?)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid character companion URL"
    );
    let path = format!("{}/", url.path().trim_end_matches('/'));
    url.set_path(&path);
    let token = match std::env::var("CONCEPTFORGE_CHARACTER_TOKEN") {
        Ok(token) => token,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(error) => return Err(error).context("reading CONCEPTFORGE_CHARACTER_TOKEN"),
    };
    ensure!(
        token.is_empty() || token.len() >= 32,
        "the character companion token must be at least 32 characters"
    );
    Ok((url, token))
}

pub async fn process(
    state: &AppState,
    job: &Job,
    iteration: &Iteration,
    comfy_used: &mut bool,
    modly_used: &mut bool,
) -> Result<()> {
    let db = &state.db;
    let entry = db::entry(db, iteration.entry_id)
        .await?
        .context("character entry not found")?;
    let concept = db::concept(db, entry.concept_id)
        .await?
        .context("concept not found")?;
    let settings = settings::load(db).await?;
    let dir = generation::entry_path(&settings, &concept, &entry)?;
    let output: CharacterOutput = sqlx::query_as("SELECT * FROM character_outputs WHERE job_id=?")
        .bind(job.id)
        .fetch_one(db)
        .await?;
    let front = db::images_of(db, iteration.id)
        .await?
        .into_iter()
        .find(|image| image.selected && image.status == db::ImageStatus::Done)
        .and_then(|image| image.filename)
        .context("approved front reference is missing")?;
    let report = |progress| {
        state.emit_progress(
            entry.id,
            entry.concept_id,
            job,
            JobStep::Character,
            progress,
        )
    };
    let comfy = ComfyUi::new(&settings.comfyui);
    let outputs = character::outputs(db, iteration.id).await?;
    let rig = outputs.iter().find(|rig| Some(rig.id) == output.rig_id);
    let modly_url = output
        .modly_url
        .as_ref()
        .or_else(|| rig.and_then(|rig| rig.modly_url.as_ref()))
        .cloned()
        .unwrap_or_else(|| settings.modly.http_url());
    let modly = Modly::new(modly_url.clone());
    let (bytes, remote_mesh) = match output.kind {
        CharacterOutputKind::View => {
            if *modly_used {
                if let Err(error) = modly.unload().await {
                    tracing::warn!("could not free Modly memory: {error:#}");
                }
                *modly_used = false;
            }
            *comfy_used = true;
            (
                generate_angle(
                    state,
                    job,
                    iteration,
                    &output,
                    &comfy,
                    &dir.join(&front),
                    report,
                )
                .await?,
                None,
            )
        }
        CharacterOutputKind::Rig | CharacterOutputKind::Animation => {
            if *comfy_used {
                if let Err(error) = comfy.free_memory().await {
                    tracing::warn!("could not free ComfyUI memory: {error:#}");
                }
                *comfy_used = false;
            }
            *modly_used = true;
            let front_bytes = tokio::fs::read(dir.join(&front)).await?;
            let path = if output.kind == CharacterOutputKind::Rig {
                let bridge = Bridge::new()?;
                bridge.check_ready().await?;
                let geometry = if let Some(path) = &output.mesh_path {
                    path.clone()
                } else {
                    let mut params = json!({
                        "remesh": "none",
                        "resolution": pixal3d_resolution(),
                        "low_vram": "low_vram",
                        "texture_size": 2048,
                    });
                    let model = if output.mode == Some(CharacterModelMode::MultiImage) {
                        let mut paths = Vec::new();
                        for angle in [
                            CharacterAngle::Right,
                            CharacterAngle::Back,
                            CharacterAngle::Left,
                        ] {
                            let Some(view) = outputs.iter().find(|o| {
                                o.kind == CharacterOutputKind::View
                                    && o.approved
                                    && o.name == angle.name()
                            }) else {
                                continue;
                            };
                            let filename = view
                                .filename
                                .as_deref()
                                .context("approved angle has no image")?;
                            let bytes = tokio::fs::read(dir.join(filename)).await?;
                            let ext =
                                output::image_extension(&bytes).context("invalid angle image")?;
                            paths.push(
                                bridge
                                    .path(
                                        &format!(
                                            "views/{}/{}.{}",
                                            output.run_key,
                                            angle.name(),
                                            ext
                                        ),
                                        bytes,
                                    )
                                    .await?,
                            );
                            params[format!("image_{}_role", paths.len() + 1)] = json!(angle.name());
                        }
                        ensure!(
                            !paths.is_empty(),
                            "approve an extra angle before running Pixal3D"
                        );
                        params["view_layout"] = json!("declared_roles");
                        params["image_role"] = json!("front");
                        params["view_fov"] = json!(20);
                        params["extra_image_paths"] = json!(paths);
                        "pixal3d/generate-mv"
                    } else {
                        "pixal3d/generate"
                    };
                    let path = model_run(
                        state,
                        job,
                        &output,
                        &modly,
                        ImageRun {
                            filename: front,
                            bytes: front_bytes,
                            model,
                            params,
                        },
                        |p| report(p * 0.65),
                    )
                    .await?;
                    sqlx::query("UPDATE character_outputs SET mesh_path=?, modly_url=? WHERE id=?")
                        .bind(&path)
                        .bind(&modly_url)
                        .bind(output.id)
                        .execute(db)
                        .await?;
                    path
                };
                check_cancel(state, job)?;
                // UniRig uses the same GPU. Release Pixal3D before launching it.
                modly.unload().await?;
                report(0.65);
                bridge
                    .rig(state, job, &output.run_key, &geometry, |p| {
                        report(0.65 + p * 0.35)
                    })
                    .await?
            } else {
                let rig_path = rig
                    .and_then(|rig| rig.mesh_path.as_deref())
                    .context("approved rig has no Modly artifact")?;
                let rig_path = rig_path
                    .strip_prefix("/workspace/")
                    .context("invalid rig artifact path")?;
                model_run(state, job, &output, &modly, ImageRun {
                    filename: front,
                    bytes: front_bytes,
                    model: "kimodo-soma-rp/animate-rigged-mesh",
                    params: json!({"remesh":"none","node_id":"animate-rigged-mesh","model_id":"kimodo-soma-rp/animate-rigged-mesh","prompt":output.prompt,"rigged_mesh_path":rig_path,"num_samples":1}),
                }, report).await?
            };
            check_cancel(state, job)?;
            let bytes = modly.download(&path).await?;
            let clip =
                (output.kind == CharacterOutputKind::Animation).then_some(output.name.as_str());
            let rig_run = (output.kind == CharacterOutputKind::Rig).then_some(&output.run_key);
            let renamed = match rig_run {
                Some(_) => crate::rig_names::humanoid_names(&bytes),
                None => Ok(None),
            };
            let (bytes, path) = match (rig_run, renamed) {
                (Some(key), Ok(Some(renamed))) => {
                    // Kimodo reads the rig from the Modly workspace, so it needs the renamed file there.
                    let staged = Bridge::new()?.stage_rig(key, renamed.clone()).await.context(
                        "could not stage the renamed rig; update and restart the Modly companion",
                    )?;
                    (renamed, staged)
                }
                (_, Err(error)) => return Err(error),
                _ => (bytes, path),
            };
            let bytes = match character_glb(bytes, clip) {
                Ok(bytes) => bytes,
                Err(error) => {
                    if clip.is_some() {
                        set_remote(state, output.id, None, None).await?;
                        if let Some(reason) = modly.kimodo_failure(&path).await {
                            return Err(anyhow::anyhow!(
                                "Kimodo could not animate this rig: {reason}. Regenerate the rig with a humanoid skeleton."
                            ));
                        }
                    }
                    return Err(error);
                }
            };
            (bytes, Some(path))
        }
    };
    check_cancel(state, job)?;
    let ext = if output.kind == CharacterOutputKind::View {
        output::image_extension(&bytes).context("ComfyUI returned an invalid image")?
    } else {
        "glb"
    };
    let filename = format!(
        "{}_character_{}_{}.{}",
        output::file_prefix(entry.number, iteration.number),
        output::sanitize(&output.name),
        output.run_key,
        ext
    );
    output::write_atomic(&dir.join(&filename), &bytes)?;
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("UPDATE character_outputs SET filename=?, mesh_path=?, modly_url=?, remote_id=NULL WHERE id=?")
        .bind(&filename).bind(remote_mesh).bind(modly_url).bind(output.id).execute(&mut *tx).await?;
    let outputs = character::outputs(&mut *tx, iteration.id).await?;
    let settled = character::settled_status(&mut tx, &entry, iteration.id, job.id).await?;
    sqlx::query("UPDATE entries SET status=?,updated_at=? WHERE id=?")
        .bind(settled)
        .bind(db::now())
        .bind(entry.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE jobs SET status=?,progress=1,error=NULL,updated_at=? WHERE id=?")
        .bind(JobStatus::Done)
        .bind(db::now())
        .bind(job.id)
        .execute(&mut *tx)
        .await?;
    if output.kind == CharacterOutputKind::Animation {
        character::enqueue_missing_animations(&mut tx, &entry, iteration.id, &outputs).await?;
    }
    tx.commit().await?;
    state.emit(entry.id).await;
    if let Err(error) = generation::write_metadata(state, iteration.id).await {
        tracing::warn!("could not write character metadata: {error:#}");
    }
    Ok(())
}

fn check_cancel(state: &AppState, job: &Job) -> Result<()> {
    ensure!(
        !state.cancel_requests.lock().unwrap().contains(&job.id),
        "Cancelled by user"
    );
    Ok(())
}

async fn generate_angle(
    state: &AppState,
    job: &Job,
    iteration: &Iteration,
    artifact: &CharacterOutput,
    comfy: &ComfyUi,
    front: &Path,
    mut report: impl FnMut(f64) + Send,
) -> Result<Vec<u8>> {
    let angle = CharacterAngle::from_name(&artifact.name)?;
    let mut existing = artifact.remote_id.clone();
    for _ in 0..3 {
        check_cancel(state, job)?;
        let id = match existing.take() {
            Some(id) => id,
            None => {
                let bytes = tokio::fs::read(front).await?;
                let ext = output::image_extension(&bytes).context("invalid front image")?;
                let reference = comfy
                    .upload_reference(format!("{}.{}", artifact.run_key, ext), bytes)
                    .await?;
                let config: EffectiveConfig = serde_json::from_str(&iteration.configuration)?;
                let (width, height) = (config.width.unwrap_or(1024), config.height.unwrap_or(1024));
                let params = GenerationParams {
                    positive_prompt: format!(
                        "Rotate only the camera around this exact character to an {} at eye level. \
                         Show one full-body character in the identical neutral A-pose, with the same \
                         proportions, clothes, details and empty hands. Match the reference scale, \
                         centered framing, lighting and plain backdrop. Keep both feet fully visible.",
                        angle.camera()
                    ),
                    negative_prompt: None,
                    seed: rand::random::<u32>().into(),
                    width: Some(width),
                    height: Some(height),
                    steps: None,
                    guidance: None,
                    models: if config.workflow == "flux-klein/standard" {
                        config.models
                    } else {
                        Default::default()
                    },
                };
                let id = comfy
                    .submit(&workflow::character_angle(&reference, &params)?)
                    .await?;
                set_remote(state, artifact.id, Some(&id), None).await?;
                id
            }
        };
        let result = tokio::select! {
            result = comfy.wait(&id, &mut report) => result,
            _ = crate::worker::cancel_requested(state, job.id) => bail!("Cancelled by user"),
        };
        match result {
            Ok(WaitResult::Done(image)) => return Ok(image.bytes),
            Ok(WaitResult::Lost) => set_remote(state, artifact.id, None, None).await?,
            Err(error) => {
                if error.to_string().starts_with("ComfyUI execution failed:") {
                    set_remote(state, artifact.id, None, None).await?;
                }
                return Err(error);
            }
        }
    }
    bail!("ComfyUI lost the angle generation")
}

struct ImageRun {
    filename: String,
    bytes: Vec<u8>,
    model: &'static str,
    params: Value,
}

async fn model_run(
    state: &AppState,
    job: &Job,
    output: &CharacterOutput,
    modly: &Modly,
    input: ImageRun,
    mut report: impl FnMut(f64) + Send,
) -> Result<String> {
    let id = match &output.remote_id {
        Some(id) => id.clone(),
        None => {
            check_cancel(state, job)?;
            let id = modly
                .submit(input.filename, input.bytes, input.model, input.params)
                .await?;
            set_remote(state, output.id, Some(&id), Some(&modly.base)).await?;
            id
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
    loop {
        check_cancel(state, job)?;
        match modly.status(&id).await? {
            Some(run) => match run.status {
                RunStatus::Pending | RunStatus::Running => {
                    report((run.progress / 100.0).clamp(0.0, 1.0))
                }
                RunStatus::Done => {
                    return run
                        .output_url
                        .context("Modly returned no character artifact");
                }
                _ => {
                    set_remote(state, output.id, None, None).await?;
                    bail!(
                        "Modly character generation failed: {}",
                        run.error.as_deref().unwrap_or("run interrupted")
                    );
                }
            },
            None => {
                set_remote(state, output.id, None, None).await?;
                bail!("Modly no longer has this run; retry to submit it again");
            }
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "Modly character generation timed out"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn set_remote(
    state: &AppState,
    id: i64,
    run: Option<&str>,
    base: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE character_outputs SET remote_id=?,modly_url=COALESCE(?,modly_url) WHERE id=?",
    )
    .bind(run)
    .bind(base)
    .bind(id)
    .execute(&state.db)
    .await?;
    Ok(())
}

pub async fn cancel(state: &AppState, job: &Job) -> Result<()> {
    let output: CharacterOutput = sqlx::query_as("SELECT * FROM character_outputs WHERE job_id=?")
        .bind(job.id)
        .fetch_one(&state.db)
        .await?;
    if let Some(id) = &output.remote_id {
        let settings = settings::load(&state.db).await?;
        if output.kind == CharacterOutputKind::View {
            ComfyUi::new(&settings.comfyui).cancel(id).await?;
        } else if output.mesh_path.is_none() {
            Modly::new(
                output
                    .modly_url
                    .unwrap_or_else(|| settings.modly.http_url()),
            )
            .cancel(id)
            .await?;
        }
        set_remote(state, output.id, None, None).await?;
    }
    Ok(())
}

struct Bridge {
    client: reqwest::Client,
    base: reqwest::Url,
}

impl Bridge {
    fn new() -> Result<Self> {
        let (base, token) = bridge_config()?;
        let mut headers = reqwest::header::HeaderMap::new();
        if !token.is_empty() {
            let mut auth = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                .context("invalid character companion token")?;
            auth.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, auth);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .build()?;
        Ok(Self { client, base })
    }

    async fn check_ready(&self) -> Result<()> {
        self.client
            .get(self.base.join("health")?)
            .send()
            .await
            .context("connecting to the Modly character companion")?
            .error_for_status()
            .context("checking the Modly character companion")?;
        Ok(())
    }

    async fn path(&self, route: &str, bytes: Vec<u8>) -> Result<String> {
        let value: Value = self
            .client
            .put(self.base.join(route)?)
            .body(bytes)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(value["path"]
            .as_str()
            .context("companion returned no image path")?
            .to_owned())
    }

    /// Places the renamed rig in the Modly workspace and returns its workspace path.
    async fn stage_rig(&self, key: &str, bytes: Vec<u8>) -> Result<String> {
        self.path(&format!("rigs/{key}/rig.glb"), bytes).await
    }

    async fn rig(
        &self,
        state: &AppState,
        job: &Job,
        key: &str,
        mesh: &str,
        mut report: impl FnMut(f64),
    ) -> Result<String> {
        let url = self.base.join(&format!("rig/{key}"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
        check_cancel(state, job)?;
        let mut start = true;
        loop {
            let request = if start {
                self.client
                    .post(url.clone())
                    .json(&json!({"mesh":mesh,"attempt":job.attempts,"generation_profile":unirig_profile(),"metadata_mode":"auto"}))
            } else {
                self.client.get(url.clone())
            };
            // Keep the worker occupied while the companion uses the GPU, even
            // if this local request was cancelled. The rig can be reused on retry.
            let status: Value = request.send().await?.error_for_status()?.json().await?;
            match status["status"].as_str() {
                Some("done") => {
                    return Ok(status["path"]
                        .as_str()
                        .context("companion returned no rig")?
                        .to_owned());
                }
                Some("error") => bail!(
                    "UniRig: {}",
                    status["error"].as_str().unwrap_or("unknown error")
                ),
                Some("running") => {
                    report(status["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0) / 100.0)
                }
                _ => bail!("invalid UniRig status"),
            }
            start = false;
            ensure!(tokio::time::Instant::now() < deadline, "UniRig timed out");
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

fn character_glb(bytes: Vec<u8>, clip_name: Option<&str>) -> Result<Vec<u8>> {
    let length =
        u32::from_le_bytes(bytes.get(12..16).context("missing GLB JSON")?.try_into()?) as usize;
    let mut graph: Value =
        serde_json::from_slice(bytes.get(20..20 + length).context("invalid GLB JSON")?)?;
    let joints: std::collections::HashSet<_> = graph["skins"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|skin| skin["joints"].as_array().into_iter().flatten())
        .filter_map(Value::as_u64)
        .collect();
    ensure!(
        !joints.is_empty(),
        "generated GLB contains no skin or skeleton"
    );
    let Some(name) = clip_name else {
        return Ok(bytes);
    };
    let clips = graph["animations"]
        .as_array_mut()
        .context("Kimodo returned no animation clips")?;
    let clip = clips
        .iter_mut()
        .find(|clip| {
            clip["channels"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|channel| {
                    channel["target"]["node"]
                        .as_u64()
                        .is_some_and(|node| joints.contains(&node))
                })
        })
        .context("Kimodo returned no animation channels for the rig")?;
    clip["name"] = json!(name);
    graph["animations"] = json!([clip]);

    // Rewrite the JSON chunk while keeping the original mesh and animation buffers.
    let mut contents = serde_json::to_vec(&graph)?;
    contents.resize(contents.len().next_multiple_of(4), b' ');
    let remaining = &bytes[20 + length..];
    let total = u32::try_from(20 + contents.len() + remaining.len())?;
    let mut output = Vec::with_capacity(total as usize);
    output.extend_from_slice(&bytes[..8]);
    output.extend_from_slice(&total.to_le_bytes());
    output.extend_from_slice(&u32::try_from(contents.len())?.to_le_bytes());
    output.extend_from_slice(b"JSON");
    output.extend_from_slice(&contents);
    output.extend_from_slice(remaining);
    Ok(output)
}
