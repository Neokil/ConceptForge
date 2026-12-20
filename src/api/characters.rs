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

async fn ready(tx: &mut sqlx::SqliteConnection, id: i64) -> ApiResult<(Entry, Iteration)> {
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
    let (entry, it) = ready(&mut tx, id).await?;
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
    let now = db::now();
    let job_id: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (iteration_id,status,step,created_at,updated_at)
         VALUES (?,'queued','character',?,?) RETURNING id",
    )
    .bind(it.id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO character_outputs (job_id,kind,name,prompt,mode,rig_id,run_key)
         VALUES (?,?,?,?,?,?,?)",
    )
    .bind(job_id)
    .bind(kind)
    .bind(name)
    .bind(prompt)
    .bind(mode)
    .bind(rig_id)
    .bind(uuid::Uuid::new_v4().simple().to_string())
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE entries SET status='generating',updated_at=? WHERE id=?")
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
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
    let (entry, it) = ready(&mut tx, entry_id).await?;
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
    let status = character::review_status(&entry, &outputs);
    // Keep an unrelated failed attempt available for retry until a new job is queued.
    if entry.status != EntryStatus::Failed {
        sqlx::query("UPDATE entries SET status=?,updated_at=? WHERE id=?")
            .bind(status)
            .bind(db::now())
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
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
