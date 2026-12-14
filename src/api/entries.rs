//! Entries, iterations, review, jobs and images.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::{ApiError, ApiResult, AppStateRef};
use crate::db::{self, Concept, Entry, EntryStatus, Image, IterationStatus, Job, JobStatus};
use crate::generation::{self, EffectiveConfig};
use crate::output;
use crate::settings::{self, GenerationConfig};
use crate::worker;

#[derive(Serialize, TS)]
#[ts(export)]
pub struct IterationDetails {
    pub id: i64,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub positive_prompt: Option<String>,
    pub negative_prompt: Option<String>,
    pub changes_made: Vec<String>,
    pub review_feedback: Option<String>,
    pub configuration: EffectiveConfig,
    pub status: IterationStatus,
    pub error: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub images: Vec<Image>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct EntryDetails {
    pub entry: Entry,
    pub concept: Concept,
    /// Only the values that differ from the defaults.
    #[ts(type = "Partial<GenerationConfig>")]
    pub overrides: Value,
    pub defaults: GenerationConfig,
    /// Defaults with the overrides applied.
    pub config: GenerationConfig,
    pub iterations: Vec<IterationDetails>,
    /// Job of the latest iteration.
    pub job: Option<Job>,
}

async fn load_entry(state: &AppStateRef, id: i64) -> ApiResult<Entry> {
    db::entry(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found("entry"))
}

pub async fn details(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<EntryDetails>> {
    let entry = load_entry(&state, id).await?;
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let settings = settings::load(&state.db).await?;
    let overrides: Value = serde_json::from_str(&entry.overrides)?;
    let config = settings::apply_overrides(&settings.defaults, &overrides)?;
    let mut iterations = Vec::new();
    let mut job = None;
    for iteration in db::iterations_of(&state.db, id).await? {
        job = db::job_of(&state.db, iteration.id).await?;
        iterations.push(IterationDetails {
            id: iteration.id,
            number: iteration.number,
            title: iteration.title,
            description: iteration.description,
            positive_prompt: iteration.positive_prompt,
            negative_prompt: iteration.negative_prompt,
            changes_made: serde_json::from_str(&iteration.changes_made)?,
            review_feedback: iteration.review_feedback,
            configuration: serde_json::from_str(&iteration.configuration)?,
            status: iteration.status,
            error: iteration.error,
            created_at: iteration.created_at,
            completed_at: iteration.completed_at,
            images: db::images_of(&state.db, iteration.id).await?,
        });
    }
    Ok(Json(EntryDetails {
        entry,
        concept,
        overrides,
        defaults: settings.defaults,
        config,
        iterations,
        job,
    }))
}

#[derive(Deserialize, TS)]
#[ts(export, optional_fields)]
pub struct EntryUpdate {
    pub title: Option<String>,
    pub description: Option<String>,
    pub folder_name: Option<String>,
    /// Replaces all overrides of the entry.
    #[ts(
        type = "Partial<import('./GenerationConfig').GenerationConfig>",
        optional
    )]
    pub overrides: Option<Value>,
}

pub async fn update(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(update): Json<EntryUpdate>,
) -> ApiResult<Json<Entry>> {
    let entry = load_entry(&state, id).await?;
    if entry.status == EntryStatus::Generating {
        return Err(ApiError::conflict(
            "the entry cannot be changed while it is generating",
        ));
    }
    let non_empty = |value: Option<String>, field: &str| -> ApiResult<Option<String>> {
        match value.map(|v| v.trim().to_string()) {
            Some(v) if v.is_empty() => {
                Err(ApiError::bad_request(format!("{field} must not be empty")))
            }
            other => Ok(other),
        }
    };
    let title = non_empty(update.title, "title")?.unwrap_or(entry.title.clone());
    let description =
        non_empty(update.description, "description")?.unwrap_or(entry.description.clone());
    let settings = settings::load(&state.db).await?;
    let overrides = match update.overrides {
        Some(overrides) => serde_json::to_string(&settings::normalize_overrides(
            &settings.defaults,
            &overrides,
        )?)?,
        None => entry.overrides.clone(),
    };
    let folder_name = match update.folder_name {
        Some(folder) => {
            let folder = output::sanitize(&folder);
            if folder != entry.folder_name {
                let taken: Option<(i64,)> = sqlx::query_as(
                    "SELECT id FROM entries WHERE concept_id = ? AND folder_name = ?",
                )
                .bind(entry.concept_id)
                .bind(&folder)
                .fetch_optional(&state.db)
                .await?;
                if taken.is_some() {
                    return Err(ApiError::conflict(format!(
                        "an entry folder named \"{folder}\" already exists"
                    )));
                }
                let concept = db::concept(&state.db, entry.concept_id)
                    .await?
                    .ok_or_else(|| ApiError::not_found("concept"))?;
                output::rename_folder(
                    &settings.output_dir()?.join(&concept.folder_name),
                    &entry.folder_name,
                    &folder,
                )?;
            }
            folder
        }
        None => entry.folder_name.clone(),
    };
    let entry: Entry = sqlx::query_as(
        "UPDATE entries SET title = ?, description = ?, folder_name = ?, overrides = ?, updated_at = ?
         WHERE id = ? RETURNING *",
    )
    .bind(title)
    .bind(description)
    .bind(folder_name)
    .bind(overrides)
    .bind(db::now())
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(entry))
}

pub async fn delete(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    let entry = load_entry(&state, id).await?;
    if entry.status == EntryStatus::Generating {
        return Err(ApiError::conflict(
            "the entry cannot be deleted while it is generating",
        ));
    }
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let settings = settings::load(&state.db).await?;
    if let Ok(dir) = generation::entry_path(&settings, &concept, &entry) {
        output::remove_folder(&dir)?;
    }
    sqlx::query("DELETE FROM entries WHERE id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(Json(()))
}

pub async fn generate(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<()>> {
    load_entry(&state, id).await?;
    generation::start(&state, id).await?;
    Ok(Json(()))
}

async fn transition(
    state: &AppStateRef,
    id: i64,
    from: EntryStatus,
    to: EntryStatus,
) -> ApiResult<Json<()>> {
    let entry = load_entry(state, id).await?;
    if entry.status != from {
        return Err(ApiError::conflict(
            format!("the entry is {:?}, not {from:?}", entry.status).to_lowercase(),
        ));
    }
    db::set_entry_status(&state.db, id, to).await?;
    state.emit(id).await;
    Ok(Json(()))
}

pub async fn accept(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    transition(&state, id, EntryStatus::Review, EntryStatus::Accepted).await
}

pub async fn reopen(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    transition(&state, id, EntryStatus::Accepted, EntryStatus::Review).await
}

pub async fn open_folder(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<()>> {
    let entry = load_entry(&state, id).await?;
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let settings = settings::load(&state.db).await?;
    let dir = generation::entry_path(&settings, &concept, &entry)?;
    std::fs::create_dir_all(&dir)?;
    open::that_detached(&dir)?;
    Ok(Json(()))
}

#[derive(Deserialize, TS)]
#[ts(export, optional_fields)]
pub struct Review {
    /// Variant numbers of the selected images.
    pub selected: Vec<i64>,
    pub feedback: Option<String>,
}

/// Saves selection and feedback of the latest iteration of an entry in review.
pub async fn review(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(review): Json<Review>,
) -> ApiResult<Json<()>> {
    let iteration = db::iteration(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found("iteration"))?;
    let entry = load_entry(&state, iteration.entry_id).await?;
    let latest = db::latest_iteration(&state.db, entry.id)
        .await?
        .map(|i| i.id);
    if entry.status != EntryStatus::Review || latest != Some(id) {
        return Err(ApiError::conflict(
            "only the latest iteration of an entry in review can be reviewed",
        ));
    }
    let feedback = review
        .feedback
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty());
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE iterations SET review_feedback = ? WHERE id = ?")
        .bind(feedback)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE images SET selected = 0 WHERE iteration_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for variant in review.selected {
        sqlx::query("UPDATE images SET selected = 1 WHERE iteration_id = ? AND variant = ?")
            .bind(id)
            .bind(variant)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    generation::write_metadata(&state, id).await?;
    Ok(Json(()))
}

pub async fn retry_job(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<()>> {
    let job: Job = sqlx::query_as("SELECT * FROM jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    if !matches!(job.status, JobStatus::Failed | JobStatus::Cancelled) {
        return Err(ApiError::conflict(
            "only failed or cancelled jobs can be retried",
        ));
    }
    let iteration = db::iteration(&state.db, job.iteration_id)
        .await?
        .ok_or_else(|| ApiError::not_found("iteration"))?;
    generation::start(&state, iteration.entry_id).await?;
    Ok(Json(()))
}

/// Cancels a queued job directly; a running job is stopped by the worker.
pub async fn cancel_job(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<()>> {
    let job: Job = sqlx::query_as("SELECT * FROM jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let claimed = sqlx::query("UPDATE jobs SET status = ? WHERE id = ? AND status = ?")
        .bind(JobStatus::Cancelled)
        .bind(id)
        .bind(JobStatus::Queued)
        .execute(&state.db)
        .await?
        .rows_affected()
        == 1;
    if claimed {
        worker::cancel(&state, &job).await?;
        return Ok(Json(()));
    }
    if job.status != JobStatus::Running {
        return Err(ApiError::conflict(
            "only queued or running jobs can be cancelled",
        ));
    }
    state.cancel_requests.lock().unwrap().insert(id);
    Ok(Json(()))
}

pub async fn image(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<impl IntoResponse> {
    let image: Image = sqlx::query_as("SELECT * FROM images WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("image"))?;
    let filename = image
        .filename
        .ok_or_else(|| ApiError::not_found("image file"))?;
    let iteration = db::iteration(&state.db, image.iteration_id)
        .await?
        .ok_or_else(|| ApiError::not_found("iteration"))?;
    let entry = load_entry(&state, iteration.entry_id).await?;
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let settings = settings::load(&state.db).await?;
    let path = generation::entry_path(&settings, &concept, &entry)?.join(&filename);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("image file"))?;
    let mime = match output::image_extension(&bytes) {
        Some("png") => "image/png",
        Some("jpg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        bytes,
    ))
}
