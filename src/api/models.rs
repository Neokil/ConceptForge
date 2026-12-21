//! Preview, revise and approve 3D candidates for a selected image.

use std::collections::BTreeSet;

use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde::Deserialize;
use ts_rs::TS;

use super::{ApiError, ApiResult, AppStateRef};
use crate::{
    approval,
    db::{self, EntryStatus, JobStep, ModelRevision},
    generation,
};

#[derive(Deserialize, TS)]
#[ts(export, optional_fields)]
pub struct RegenerateModel {
    pub feedback: Option<String>,
    pub reuse_geometry: Option<bool>,
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct ApproveModels {
    pub model_ids: Vec<i64>,
}

#[derive(Deserialize, TS)]
#[ts(export, optional_fields)]
pub struct ModelReview {
    pub model_ids: Vec<i64>,
    pub feedback: Option<String>,
}

async fn review_image(
    tx: &mut sqlx::SqliteConnection,
    image_id: i64,
) -> ApiResult<(i64, i64, EntryStatus)> {
    let (entry_id, iteration_id, status): (i64, i64, EntryStatus) = sqlx::query_as(
        "SELECT e.id, i.id, e.status FROM images img JOIN iterations i ON i.id = img.iteration_id
         JOIN entries e ON e.id = i.entry_id
         WHERE img.id = ? AND img.selected AND img.status = 'done' AND NOT img.models_discarded
         AND e.entry_type = 'object'
         AND i.number = (SELECT MAX(number) FROM iterations WHERE entry_id = e.id)",
    )
    .bind(image_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("selected image"))?;
    let model_job = db::job_of(&mut *tx, iteration_id)
        .await?
        .is_some_and(|job| job.step == JobStep::Models);
    if status != EntryStatus::ModelReview
        && !(model_job && matches!(status, EntryStatus::Failed | EntryStatus::Generating))
    {
        return Err(ApiError::conflict(
            "this entry is not ready for model review",
        ));
    }
    if status == EntryStatus::Generating {
        let ready: Option<bool> = sqlx::query_scalar(
            "SELECT filename IS NOT NULL FROM model_revisions m WHERE image_id = ?
             AND NOT EXISTS (SELECT 1 FROM jobs WHERE idle_model_id = m.id)
             ORDER BY number DESC LIMIT 1",
        )
        .bind(image_id)
        .fetch_optional(&mut *tx)
        .await?;
        if ready != Some(true) {
            return Err(ApiError::conflict("this image is still generating a model"));
        }
    }
    let already_approved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM model_revisions WHERE image_id = ? AND approved)",
    )
    .bind(image_id)
    .fetch_one(&mut *tx)
    .await?;
    if already_approved {
        return Err(ApiError::conflict(
            "this image already has an approved model",
        ));
    }
    Ok((entry_id, iteration_id, status))
}

async fn review_target(
    tx: &mut sqlx::SqliteConnection,
    model_id: i64,
) -> ApiResult<(ModelRevision, i64, i64, EntryStatus)> {
    let model: ModelRevision =
        sqlx::query_as("SELECT * FROM model_revisions WHERE id = ? AND filename IS NOT NULL")
            .bind(model_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::not_found("model candidate"))?;
    let (entry_id, iteration_id, status) = review_image(tx, model.image_id).await?;
    Ok((model, entry_id, iteration_id, status))
}

pub async fn save_review(
    State(state): State<AppStateRef>,
    Path(image_id): Path<i64>,
    Json(review): Json<ModelReview>,
) -> ApiResult<Json<()>> {
    let feedback = review
        .feedback
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if feedback.is_some_and(|s| s.chars().count() > 4000) {
        return Err(ApiError::bad_request(
            "model feedback must be at most 4000 characters",
        ));
    }
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (entry_id, iteration_id, _) = review_image(&mut tx, image_id).await?;
    sqlx::query("UPDATE images SET model_review_feedback = ? WHERE id = ?")
        .bind(feedback)
        .bind(image_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE model_revisions SET review_selected = 0 WHERE image_id = ? AND review_selected",
    )
    .bind(image_id)
    .execute(&mut *tx)
    .await?;
    for id in review.model_ids {
        let updated = sqlx::query(
            "UPDATE model_revisions SET review_selected = 1 WHERE id = ? AND image_id = ? AND filename IS NOT NULL",
        ).bind(id).bind(image_id).execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            return Err(ApiError::bad_request(
                "all model versions must be ready and belong to the selected image",
            ));
        }
    }
    tx.commit().await?;
    generation::write_metadata(&state, iteration_id).await?;
    state.emit(entry_id).await;
    Ok(Json(()))
}

pub async fn regenerate(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(request): Json<RegenerateModel>,
) -> ApiResult<Json<()>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (model, entry_id, iteration_id, status) = review_target(&mut tx, id).await?;
    if status == EntryStatus::Generating {
        return Err(ApiError::conflict(
            "wait for the current model generation before regenerating this entry again",
        ));
    }
    let feedback = request
        .feedback
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if feedback.is_some_and(|s| s.chars().count() > 4000) {
        return Err(ApiError::bad_request(
            "model feedback must be at most 4000 characters",
        ));
    }
    let reuse_geometry = request.reuse_geometry == Some(true);
    if reuse_geometry && feedback.is_some() {
        return Err(ApiError::bad_request(
            "a revised reference requires new geometry",
        ));
    }
    let (reference, prompt, negative) = if feedback.is_none() {
        (
            model.reference_filename,
            model.reference_prompt,
            model.reference_negative_prompt,
        )
    } else {
        (None, None, None)
    };
    sqlx::query(
        "INSERT INTO model_revisions (image_id, number, based_on, feedback, reference_filename,
                                       reference_prompt, reference_negative_prompt, created_at,
                                       modly_run_id, modly_base_url, modly_model, game_mesh_path, model_quality)
         SELECT ?1, MAX(number) + 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
         FROM model_revisions WHERE image_id = ?1",
    )
    .bind(model.image_id)
    .bind(model.id)
    .bind(feedback)
    .bind(reference)
    .bind(prompt)
    .bind(negative)
    .bind(db::now())
    .bind(model.modly_run_id.filter(|_| reuse_geometry))
    .bind(model.modly_base_url.filter(|_| reuse_geometry))
    .bind(model.modly_model.filter(|_| reuse_geometry))
    .bind(model.game_mesh_path.filter(|_| reuse_geometry))
    .bind(model.model_quality.filter(|_| reuse_geometry))
    .execute(&mut *tx)
    .await?;
    approval::enqueue_models(&mut tx, entry_id, iteration_id).await?;
    tx.commit().await?;
    state.emit(entry_id).await;
    state.wake.notify_one();
    Ok(Json(()))
}

pub async fn approve(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    approve_versions(&state, None, vec![id]).await
}

pub async fn approve_many(
    State(state): State<AppStateRef>,
    Path(image_id): Path<i64>,
    Json(request): Json<ApproveModels>,
) -> ApiResult<Json<()>> {
    approve_versions(&state, Some(image_id), request.model_ids).await
}

pub async fn discard(
    State(state): State<AppStateRef>,
    Path(image_id): Path<i64>,
) -> ApiResult<Json<()>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (entry_id, iteration_id, status) = review_image(&mut tx, image_id).await?;
    sqlx::query("UPDATE images SET models_discarded = 1 WHERE id = ?")
        .bind(image_id)
        .execute(&mut *tx)
        .await?;
    finish_review(&mut tx, entry_id, iteration_id, status).await?;
    tx.commit().await?;
    generation::write_metadata(&state, iteration_id).await?;
    state.emit(entry_id).await;
    Ok(Json(()))
}

async fn approve_versions(
    state: &AppStateRef,
    image_id: Option<i64>,
    model_ids: Vec<i64>,
) -> ApiResult<Json<()>> {
    let ids: BTreeSet<i64> = model_ids.into_iter().collect();
    let first = *ids
        .first()
        .ok_or_else(|| ApiError::bad_request("select at least one model version"))?;
    if ids.len() != 1 {
        return Err(ApiError::bad_request("select one model version per image"));
    }
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let (model, entry_id, iteration_id, status) = review_target(&mut tx, first).await?;
    if image_id.is_some_and(|id| id != model.image_id) {
        return Err(ApiError::bad_request(
            "all model versions must belong to the selected image",
        ));
    }
    sqlx::query("UPDATE model_revisions SET approved = 1 WHERE id = ?")
        .bind(model.id)
        .execute(&mut *tx)
        .await?;
    finish_review(&mut tx, entry_id, iteration_id, status).await?;
    tx.commit().await?;
    generation::write_metadata(state, iteration_id).await?;
    state.emit(entry_id).await;
    Ok(Json(()))
}

async fn finish_review(
    tx: &mut sqlx::SqliteConnection,
    entry_id: i64,
    iteration_id: i64,
    status: EntryStatus,
) -> sqlx::Result<()> {
    let (remaining, missing_models): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE NOT EXISTS (
             SELECT 1 FROM model_revisions m WHERE m.image_id = img.id AND m.filename IS NOT NULL
         ))
         FROM images img WHERE img.iteration_id = ? AND img.selected AND img.status = 'done'
           AND NOT img.models_discarded AND NOT EXISTS (
               SELECT 1 FROM model_revisions m WHERE m.image_id = img.id AND m.approved)",
    )
    .bind(iteration_id)
    .fetch_one(&mut *tx)
    .await?;
    let next = if remaining == 0 {
        EntryStatus::Accepted
    } else if status == EntryStatus::Failed && missing_models == 0 {
        EntryStatus::ModelReview
    } else {
        status
    };
    if next != status {
        sqlx::query("UPDATE entries SET status = ?, updated_at = ? WHERE id = ?")
            .bind(next)
            .bind(db::now())
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

pub async fn preview(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Response> {
    file(&state, id, true).await
}

pub async fn reference(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    file(&state, id, false).await
}

pub(super) async fn latest(state: &AppStateRef, image_id: i64) -> ApiResult<Response> {
    let id = sqlx::query_scalar(
        "SELECT m.id FROM model_revisions m JOIN images img ON img.id=m.image_id
         WHERE img.id = ? AND NOT img.models_discarded AND m.filename IS NOT NULL
         ORDER BY m.approved DESC, m.number DESC LIMIT 1",
    )
    .bind(image_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("model"))?;
    file(state, id, true).await
}

async fn file(state: &AppStateRef, id: i64, mesh: bool) -> ApiResult<Response> {
    let (iteration_id, filename): (i64, Option<String>) = sqlx::query_as(
        "SELECT i.iteration_id, CASE WHEN ? THEN m.filename ELSE m.reference_filename END
         FROM model_revisions m JOIN images i ON i.id = m.image_id WHERE m.id = ?",
    )
    .bind(mesh)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("model candidate"))?;
    super::entries::asset_file(state, iteration_id, filename, mesh).await
}
