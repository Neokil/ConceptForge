//! Entries, iterations, review, jobs and images.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::concepts::GenerateResult;
use super::{ApiError, ApiResult, AppStateRef};
use crate::character::{self, CharacterModelMode, EntryType, RequiredAnimation};
use crate::db::{
    self, Concept, Entry, EntryStatus, Image, ImageStatus, IterationStatus, Job, JobStatus,
    JobStep, ModelRevision,
};
use crate::generation::{self, EffectiveConfig};
use crate::model_quality::ModelQuality;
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
    pub models: Vec<ModelRevision>,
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
    pub automatic_model_quality: ModelQuality,
    pub character_outputs: Vec<crate::character::CharacterOutput>,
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
    let automatic_model_quality = ModelQuality::Auto.resolve(&entry.title, &entry.description);
    let mut iterations = Vec::new();
    let mut job = None;
    let mut latest_id = None;
    for iteration in db::iterations_of(&state.db, id).await? {
        latest_id = Some(iteration.id);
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
            models: db::models_of(&state.db, iteration.id).await?,
        });
    }
    let character_outputs = match latest_id {
        Some(id) if entry.entry_type == EntryType::Character => {
            character::outputs(&state.db, id).await?
        }
        _ => Vec::new(),
    };
    Ok(Json(EntryDetails {
        entry,
        concept,
        overrides,
        defaults: settings.defaults,
        config,
        automatic_model_quality,
        iterations,
        job,
        character_outputs,
    }))
}

pub async fn set_model_quality(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(quality): Json<ModelQuality>,
) -> ApiResult<Json<()>> {
    let changed = sqlx::query("UPDATE entries SET model_quality = ?, updated_at = ? WHERE id = ?")
        .bind(quality)
        .bind(db::now())
        .bind(id)
        .execute(&state.db)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(ApiError::not_found("entry"));
    }
    state.emit(id).await;
    Ok(Json(()))
}

pub async fn set_character_model_mode(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(mode): Json<CharacterModelMode>,
) -> ApiResult<Json<()>> {
    // This is a preference for future runs. Changing it does not touch the
    // approved front reference, entry status, or any running jobs.
    let updated = sqlx::query(
        "UPDATE entries SET character_model_mode = ?, updated_at = ?
         WHERE id = ? AND entry_type = 'character'",
    )
    .bind(mode)
    .bind(db::now())
    .bind(id)
    .execute(&state.db)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("character entry"));
    }
    state.emit(id).await;
    Ok(Json(()))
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
    pub animations: Option<Vec<RequiredAnimation>>,
}

pub async fn update(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    Json(update): Json<EntryUpdate>,
) -> ApiResult<Json<Entry>> {
    let entry = load_entry(&state, id).await?;
    if entry.status == EntryStatus::Generating || db::idle_models_active(&state.db, id).await? {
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
    let animations = if let Some(mut animations) = update.animations {
        if entry.entry_type != EntryType::Character {
            return Err(ApiError::bad_request("only characters can have animations"));
        }
        character::validate_animations(&mut animations)
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
        Some(sqlx::types::Json(animations))
    } else {
        None
    };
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
        "UPDATE entries SET title = ?, description = ?, folder_name = ?, overrides = ?,
                            animations = COALESCE(?, animations), updated_at = ?
         WHERE id = ? RETURNING *",
    )
    .bind(title)
    .bind(description)
    .bind(folder_name)
    .bind(overrides)
    .bind(animations)
    .bind(db::now())
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    if entry.entry_type == EntryType::Character
        && entry.status == EntryStatus::Accepted
        && let Some(iteration) = db::latest_iteration(&state.db, id).await?
        && character::review_status(&entry, &character::outputs(&state.db, iteration.id).await?)
            != EntryStatus::Accepted
    {
        let entry = sqlx::query_as(
            "UPDATE entries SET status='images_accepted' WHERE id=? AND status='accepted' RETURNING *",
        ).bind(id).fetch_optional(&state.db).await?;
        if let Some(entry) = entry {
            state.emit(id).await;
            return Ok(Json(entry));
        }
    }
    Ok(Json(entry))
}

pub async fn delete(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    let settings = settings::load(&state.db).await?;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let entry: Entry = sqlx::query_as("SELECT * FROM entries WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::not_found("entry"))?;
    if entry.status == EntryStatus::Generating || db::idle_models_active(&mut *tx, id).await? {
        return Err(ApiError::conflict(
            "the entry cannot be deleted while it is generating",
        ));
    }
    let concept: Concept = sqlx::query_as("SELECT * FROM concepts WHERE id = ?")
        .bind(entry.concept_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    if let Ok(dir) = generation::entry_path(&settings, &concept, &entry) {
        output::remove_folder(&dir)?;
    }
    sqlx::query("DELETE FROM entries WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let queued = crate::approval::queue_ready_models(&mut tx, Some(entry.concept_id)).await?;
    tx.commit().await?;
    if !queued.is_empty() {
        state.wake.notify_one();
        for id in queued {
            state.emit(id).await;
        }
    }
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

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct AcceptReview {
    pub iteration_id: i64,
    pub review: Review,
}

pub async fn accept(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
    review: Option<Json<AcceptReview>>,
) -> ApiResult<Json<()>> {
    let entry = load_entry(&state, id).await?;
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let now = db::now();
    let updated = sqlx::query("UPDATE entries SET status = 'generating', updated_at = ? WHERE id = ? AND status = 'review'")
        .bind(&now).bind(id).execute(&mut *tx).await?.rows_affected();
    if updated != 1 {
        return Err(ApiError::conflict(
            "only an entry in review can be accepted",
        ));
    }
    let iteration = db::latest_iteration(&mut *tx, id)
        .await?
        .filter(|iteration| iteration.status == IterationStatus::Review)
        .ok_or_else(|| ApiError::conflict("there is no completed iteration to accept"))?;
    if let Some(Json(review)) = review {
        if review.iteration_id != iteration.id {
            return Err(ApiError::conflict(
                "the iteration changed; review the latest images before accepting",
            ));
        }
        let images = db::images_of(&mut *tx, iteration.id).await?;
        if review.review.selected.iter().any(|variant| {
            !images
                .iter()
                .any(|image| image.variant == *variant && image.status == ImageStatus::Done)
        }) {
            return Err(ApiError::conflict(
                "a selected image is no longer available",
            ));
        }
        save_review(&mut tx, iteration.id, review.review).await?;
    }
    if entry.entry_type == EntryType::Character {
        let selected: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM images WHERE iteration_id = ? AND selected AND status = 'done'",
        )
        .bind(iteration.id)
        .fetch_one(&mut *tx)
        .await?;
        if selected != 1 {
            return Err(ApiError::bad_request(
                "select one front reference for the character",
            ));
        }
    }
    sqlx::query(
        "INSERT INTO jobs (iteration_id, status, step, created_at, updated_at)
                 VALUES (?, 'queued', 'finalize', ?, ?)",
    )
    .bind(iteration.id)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    state.emit(id).await;
    state.wake.notify_one();
    Ok(Json(()))
}

pub async fn reopen(State(state): State<AppStateRef>, Path(id): Path<i64>) -> ApiResult<Json<()>> {
    load_entry(&state, id).await?;
    let updated = sqlx::query(
        "UPDATE entries SET status = 'review', updated_at = ? WHERE id = ?
         AND status IN ('accepted', 'images_accepted', 'model_review')
         AND NOT EXISTS (SELECT 1 FROM jobs j JOIN iterations i ON i.id = j.iteration_id
                         WHERE i.entry_id = entries.id AND j.idle_model_id IS NOT NULL
                           AND j.status IN ('queued', 'running'))",
    )
    .bind(db::now())
    .bind(id)
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(ApiError::conflict(
            "only an accepted entry without active generation can be reopened",
        ));
    }
    state.emit(id).await;
    Ok(Json(()))
}

/// Takes a finished object back to 3D review: approvals and discards are cleared.
pub async fn reopen_models(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<Json<()>> {
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let updated = sqlx::query(
        "UPDATE entries SET status = 'model_review', updated_at = ? WHERE id = ?
         AND status = 'accepted' AND entry_type = 'object'",
    )
    .bind(db::now())
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(ApiError::conflict(
            "only a finished object can return to 3D review",
        ));
    }
    let iteration = db::latest_iteration(&mut *tx, id)
        .await?
        .ok_or_else(|| ApiError::conflict("the entry has no iteration"))?;
    sqlx::query(
        "UPDATE model_revisions SET approved = 0 WHERE image_id IN (SELECT id FROM images WHERE iteration_id = ?)",
    )
    .bind(iteration.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE images SET models_discarded = 0 WHERE iteration_id = ?")
        .bind(iteration.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.emit(id).await;
    Ok(Json(()))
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
    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    let entry = sqlx::query_scalar::<_, EntryStatus>("SELECT status FROM entries WHERE id = ?")
        .bind(iteration.entry_id)
        .fetch_optional(&mut *tx)
        .await?;
    let latest = db::latest_iteration(&mut *tx, iteration.entry_id)
        .await?
        .map(|i| i.id);
    if entry != Some(EntryStatus::Review) || latest != Some(id) {
        return Err(ApiError::conflict(
            "only the latest iteration of an entry in review can be reviewed",
        ));
    }
    save_review(&mut tx, id, review).await?;
    tx.commit().await?;
    if let Some(entry) = db::entry(&state.db, iteration.entry_id).await?
        && entry.status == EntryStatus::Review
    {
        generation::write_metadata(&state, id).await?;
    }
    Ok(Json(()))
}

async fn save_review(tx: &mut sqlx::SqliteConnection, id: i64, review: Review) -> ApiResult<()> {
    let feedback = review
        .feedback
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty());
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
        sqlx::query("UPDATE images SET selected = 1 WHERE iteration_id = ? AND variant = ? AND status = 'done'")
            .bind(id)
            .bind(variant)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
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
    if job.idle_model_id.is_some()
        || !matches!(job.status, JobStatus::Failed | JobStatus::Cancelled)
    {
        return Err(ApiError::conflict(
            "only failed or cancelled jobs can be retried",
        ));
    }
    let iteration = db::iteration(&state.db, job.iteration_id)
        .await?
        .ok_or_else(|| ApiError::not_found("iteration"))?;
    generation::retry(&state, iteration.entry_id, job.id, job.status).await?;
    Ok(Json(()))
}

pub async fn retry_failed_jobs(
    State(state): State<AppStateRef>,
) -> ApiResult<Json<GenerateResult>> {
    let failed: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT e.id, e.title, j.id
         FROM entries e
         JOIN iterations i ON i.id = (
             SELECT id FROM iterations WHERE entry_id = e.id ORDER BY number DESC LIMIT 1
         )
         JOIN jobs j ON j.id = (
             SELECT id FROM jobs WHERE iteration_id = i.id ORDER BY id DESC LIMIT 1
         )
         WHERE e.status = 'failed' AND j.status = 'failed' AND j.idle_model_id IS NULL
         ORDER BY e.concept_id, e.number",
    )
    .fetch_all(&state.db)
    .await?;
    let mut result = GenerateResult {
        started: 0,
        errors: Vec::new(),
    };
    for (entry_id, title, job_id) in failed {
        match generation::retry(&state, entry_id, job_id, JobStatus::Failed).await {
            Ok(()) => result.started += 1,
            Err(error) => result.errors.push(format!("{title}: {error:#}")),
        }
    }
    for (entry_id, iteration_id, rig_id, name, prompt) in
        character::failed_clips(&state.db, None).await?
    {
        let queued = async {
            let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
            let entry: Option<Entry> = sqlx::query_as("SELECT * FROM entries WHERE id = ?")
                .bind(entry_id)
                .fetch_optional(&mut *tx)
                .await?;
            let Some(entry) = entry.filter(|entry| {
                entry
                    .animations
                    .iter()
                    .any(|clip| clip.name == name && clip.prompt == prompt)
            }) else {
                return Ok::<_, sqlx::Error>(None);
            };
            character::enqueue(
                &mut tx,
                entry_id,
                iteration_id,
                character::NewOutput {
                    kind: character::CharacterOutputKind::Animation,
                    name: &name,
                    prompt: Some(&prompt),
                    mode: None,
                    rig_id: Some(rig_id),
                },
            )
            .await?;
            tx.commit().await?;
            Ok(Some(entry.title))
        }
        .await;
        match queued {
            Ok(Some(_)) => {
                result.started += 1;
                state.emit(entry_id).await;
                state.wake.notify_one();
            }
            Ok(None) => {}
            Err(error) => result.errors.push(format!("{name}: {error}")),
        }
    }
    Ok(Json(result))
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
    if job.step == JobStep::Finalize {
        return Err(ApiError::conflict(
            "finalizing an accepted review cannot be cancelled",
        ));
    }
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
    let status = sqlx::query_scalar::<_, JobStatus>("SELECT status FROM jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
    if status != Some(JobStatus::Running) {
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
    asset_file(&state, image.iteration_id, image.filename, false).await
}

pub async fn model(
    State(state): State<AppStateRef>,
    Path(id): Path<i64>,
) -> ApiResult<impl IntoResponse> {
    super::models::latest(&state, id).await
}

pub(super) async fn asset_file(
    state: &AppStateRef,
    iteration_id: i64,
    filename: Option<String>,
    model: bool,
) -> ApiResult<axum::response::Response> {
    let file_kind = if model { "model file" } else { "image file" };
    let filename = filename.ok_or_else(|| ApiError::not_found(file_kind))?;
    let iteration = db::iteration(&state.db, iteration_id)
        .await?
        .ok_or_else(|| ApiError::not_found("iteration"))?;
    let entry = load_entry(state, iteration.entry_id).await?;
    let concept = db::concept(&state.db, entry.concept_id)
        .await?
        .ok_or_else(|| ApiError::not_found("concept"))?;
    let settings = settings::load(&state.db).await?;
    let path = generation::entry_path(&settings, &concept, &entry)?.join(&filename);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found(file_kind))?;
    if model {
        return Ok((
            [
                (header::CONTENT_TYPE, "model/gltf-binary".to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                ),
            ],
            bytes,
        )
            .into_response());
    }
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
    )
        .into_response())
}
