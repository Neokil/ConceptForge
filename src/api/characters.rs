use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde::Deserialize;
use ts_rs::TS;

use super::{ApiError, ApiResult, AppStateRef};
use crate::character::{self, CharacterAngle, CharacterModelMode, CharacterOutputKind};
use crate::db::{self, Entry, EntryStatus, Iteration};

#[derive(Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum GenerateCharacter {
    View { angle: CharacterAngle },
    Rig,
    Animation { name: String },
}

async fn ready(
    tx: &mut sqlx::SqliteConnection,
    id: i64,
    while_generating: bool,
) -> ApiResult<(Entry, Iteration)> {
    let entry: Entry =
        sqlx::query_as("SELECT * FROM entries WHERE id=? AND entry_type='character'")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::not_found("character"))?;
    let iteration = db::latest_iteration(&mut *tx, id)
        .await?
        .filter(|it| it.saved_input.is_some())
        .ok_or_else(|| ApiError::conflict("approve the front reference first"))?;
    let failed_character_job = entry.status == EntryStatus::Failed
        && db::job_of(&mut *tx, iteration.id)
            .await?
            .is_some_and(|job| job.step == db::JobStep::Character);
    if !matches!(
        entry.status,
        EntryStatus::ImagesAccepted | EntryStatus::Accepted
    ) && !failed_character_job
        && !(while_generating && entry.status == EntryStatus::Generating)
    {
        return Err(ApiError::conflict(
            "the character is not ready for this action",
        ));
    }
    Ok((entry, iteration))
}

pub async fn generate(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(request): Json<GenerateCharacter>,
) -> ApiResult<Json<()>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (entry, it) = ready(
        &mut tx,
        id,
        matches!(request, GenerateCharacter::Animation { .. }),
    )
    .await?;
    let outputs = character::outputs(&mut *tx, it.id).await?;
    let (kind, name, prompt, mode, rig_id) = match &request {
        GenerateCharacter::View { angle } => {
            (CharacterOutputKind::View, angle.name(), None, None, None)
        }
        GenerateCharacter::Rig => {
            if entry.character_model_mode == CharacterModelMode::MultiImage
                && !outputs
                    .iter()
                    .any(|out| out.kind == CharacterOutputKind::View && out.approved)
            {
                return Err(ApiError::conflict(
                    "approve at least one additional angle or switch to Single image",
                ));
            }
            crate::character_worker::bridge_config()?;
            (
                CharacterOutputKind::Rig,
                "rig",
                None,
                Some(entry.character_model_mode),
                None,
            )
        }
        GenerateCharacter::Animation { name } => {
            let clip = entry
                .animations
                .iter()
                .find(|clip| clip.name == *name)
                .ok_or_else(|| ApiError::not_found("required animation"))?;
            let rig = outputs
                .iter()
                .find(|out| out.kind == CharacterOutputKind::Rig && out.approved)
                .ok_or_else(|| ApiError::conflict("approve a rig before generating animation"))?;
            (
                CharacterOutputKind::Animation,
                clip.name.as_str(),
                Some(clip.prompt.as_str()),
                None,
                Some(rig.id),
            )
        }
    };
    character::enqueue(
        &mut tx,
        id,
        it.id,
        character::NewOutput {
            kind,
            name,
            prompt,
            mode,
            rig_id,
        },
    )
    .await?;
    tx.commit().await?;
    state.emit(id).await;
    state.wake.notify_one();
    Ok(Json(()))
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct CharacterApproval {
    pub approved: bool,
}

pub async fn approve(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(request): Json<CharacterApproval>,
) -> ApiResult<Json<()>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (entry_id, iteration_id): (i64, i64) = sqlx::query_as(
        "SELECT i.entry_id,i.id FROM character_outputs a JOIN jobs j ON j.id=a.job_id
         JOIN iterations i ON i.id=j.iteration_id WHERE a.id=? AND a.filename IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("character output"))?;
    let (entry, it) = ready(&mut tx, entry_id, true).await?;
    if iteration_id != it.id {
        return Err(ApiError::conflict(
            "this output belongs to an older front reference",
        ));
    }
    let mut outputs = character::outputs(&mut *tx, it.id).await?;
    let output = outputs.iter().find(|out| out.id == id).unwrap().clone();
    if request.approved
        && output.kind == CharacterOutputKind::Animation
        && (!outputs
            .iter()
            .any(|rig| Some(rig.id) == output.rig_id && rig.approved)
            || !entry.animations.iter().any(|clip| {
                clip.name == output.name && Some(clip.prompt.as_str()) == output.prompt.as_deref()
            }))
    {
        return Err(ApiError::conflict(
            "this clip belongs to a different rig or animation prompt",
        ));
    }
    for candidate in &mut outputs {
        let approved = if candidate.id == id {
            request.approved
        } else if request.approved
            && candidate.kind == output.kind
            && candidate.name == output.name
            && candidate.rig_id == output.rig_id
            && candidate.prompt == output.prompt
        {
            false
        } else {
            continue;
        };
        if candidate.approved != approved {
            sqlx::query("UPDATE character_outputs SET approved=? WHERE id=?")
                .bind(approved)
                .bind(candidate.id)
                .execute(&mut *tx)
                .await?;
            candidate.approved = approved;
        }
    }
    let queued = request.approved
        && output.kind == CharacterOutputKind::Rig
        && character::enqueue_missing_animations(&mut tx, &entry, it.id, &outputs).await?;
    // Keep an unrelated failed attempt available for retry until a new job is queued.
    let settled = character::settled_status(&mut tx, &entry, it.id, 0).await?;
    if !queued && entry.status != EntryStatus::Failed {
        sqlx::query("UPDATE entries SET status=?,updated_at=? WHERE id=?")
            .bind(settled)
            .bind(db::now())
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    if queued {
        state.wake.notify_one();
    }
    state.emit(entry_id).await;
    if let Err(error) = crate::generation::write_metadata(&state, iteration_id).await {
        tracing::warn!("could not write character approval metadata: {error:#}");
    }
    Ok(Json(()))
}

pub async fn asset(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Response> {
    let (iteration, filename, kind): (i64, Option<String>, CharacterOutputKind) = sqlx::query_as(
        "SELECT j.iteration_id,a.filename,a.kind FROM character_outputs a JOIN jobs j ON j.id=a.job_id WHERE a.id=?",
    ).bind(id).fetch_optional(&state.db).await?.ok_or_else(|| ApiError::not_found("character output"))?;
    super::entries::asset_file(
        &state,
        iteration,
        filename,
        kind != CharacterOutputKind::View,
    )
    .await
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct DiscardRig {
    pub regenerate: bool,
}

/// Removes a rig with its clips and files, optionally queueing a replacement rig.
pub async fn discard(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(request): Json<DiscardRig>,
) -> ApiResult<Json<()>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (entry_id, iteration_id, kind): (i64, i64, CharacterOutputKind) = sqlx::query_as(
        "SELECT i.entry_id, i.id, a.kind FROM character_outputs a JOIN jobs j ON j.id = a.job_id
         JOIN iterations i ON i.id = j.iteration_id WHERE a.id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("character output"))?;
    if kind != CharacterOutputKind::Rig {
        return Err(ApiError::bad_request("only rigs can be discarded"));
    }
    let (entry, it) = ready(&mut tx, entry_id, true).await?;
    if iteration_id != it.id {
        return Err(ApiError::conflict(
            "this rig belongs to an older front reference",
        ));
    }
    let busy: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM character_outputs a JOIN jobs j ON j.id = a.job_id
         WHERE (a.id = ?1 OR a.rig_id = ?1) AND j.status IN ('queued', 'running')",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if busy > 0 {
        return Err(ApiError::conflict(
            "cancel the running jobs for this rig first",
        ));
    }
    let files: Vec<Option<String>> =
        sqlx::query_scalar("SELECT filename FROM character_outputs WHERE id = ?1 OR rig_id = ?1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query(
        "DELETE FROM jobs WHERE id IN (SELECT job_id FROM character_outputs WHERE id = ?1 OR rig_id = ?1)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let outputs = character::outputs(&mut *tx, it.id).await?;
    let can_regenerate = request.regenerate
        && (entry.character_model_mode == CharacterModelMode::SingleImage
            || outputs
                .iter()
                .any(|out| out.kind == CharacterOutputKind::View && out.approved));
    if can_regenerate {
        character::enqueue(
            &mut tx,
            entry_id,
            it.id,
            character::NewOutput {
                kind: CharacterOutputKind::Rig,
                name: "rig",
                prompt: None,
                mode: Some(entry.character_model_mode),
                rig_id: None,
            },
        )
        .await?;
    } else {
        let settled = character::settled_status(&mut tx, &entry, it.id, 0).await?;
        sqlx::query("UPDATE entries SET status = ?, updated_at = ? WHERE id = ?")
            .bind(settled)
            .bind(db::now())
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let dir =
        crate::generation::entry_path(&crate::settings::load(&state.db).await?, &concept, &entry)?;
    for file in files.into_iter().flatten() {
        let _ = crate::output::remove_file(&dir.join(file));
    }
    state.emit(entry_id).await;
    state.wake.notify_one();
    if let Err(error) = crate::generation::write_metadata(&state, iteration_id).await {
        tracing::warn!("could not write character metadata: {error:#}");
    }
    Ok(Json(()))
}
