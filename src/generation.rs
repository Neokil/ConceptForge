//! Starting iterations, resolving the effective configuration and writing metadata.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::AppState;
use crate::db::{
    self, Concept, Entry, EntryStatus, ImageStatus, IterationStatus, JobStatus, JobStep,
};
use crate::output;
use crate::settings::{self, SeedMode, Settings};
use crate::workflow::{self, Workflow};

/// Fully resolved configuration of one iteration, stored as a snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EffectiveConfig {
    pub prompt_llm: String,
    pub workflow: String,
    pub models: BTreeMap<String, String>,
    pub variants: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub guidance: Option<f64>,
    pub seed: SeedMode,
}

pub fn resolve(
    state: &AppState,
    settings: &Settings,
    entry: &Entry,
) -> Result<(EffectiveConfig, Workflow)> {
    let overrides: Value = serde_json::from_str(&entry.overrides)?;
    let config = settings::apply_overrides(&settings.defaults, &overrides)?;
    let prompt_llm = config
        .prompt_llm
        .filter(|s| !s.is_empty())
        .context("no prompt LLM selected")?;
    let workflow_id = config
        .workflow
        .filter(|s| !s.is_empty())
        .context("no workflow selected")?;
    let workflow = workflow::load(&state.workflows_dir, &workflow_id)?;
    let info = workflow.info();
    if config.variants == 0 {
        bail!("variants must be at least 1");
    }
    let models = info
        .models
        .iter()
        .map(|(key, file_value)| {
            (
                key.clone(),
                config.models.get(key).unwrap_or(file_value).clone(),
            )
        })
        .collect();
    let effective = EffectiveConfig {
        prompt_llm,
        workflow: workflow_id,
        models,
        variants: config.variants,
        width: if info.supports_width {
            config.width.or(info.width)
        } else {
            None
        },
        height: if info.supports_height {
            config.height.or(info.height)
        } else {
            None
        },
        steps: if info.supports_steps {
            config.steps.or(info.steps)
        } else {
            None
        },
        guidance: if info.supports_guidance {
            config.guidance.or(info.guidance)
        } else {
            None
        },
        seed: config.seed,
    };
    Ok((effective, workflow))
}

pub fn entry_path(settings: &Settings, concept: &Concept, entry: &Entry) -> Result<PathBuf> {
    Ok(output::entry_dir(
        &settings.output_dir()?,
        &concept.folder_name,
        &entry.folder_name,
    ))
}

/// Starts the next iteration of an entry, or retries its failed latest iteration.
pub async fn start(state: &AppState, entry_id: i64) -> Result<()> {
    start_entry(state, entry_id, None).await
}

/// Retries a specific job only if it is still the entry's latest failed work.
pub async fn retry(state: &AppState, entry_id: i64, job_id: i64, status: JobStatus) -> Result<()> {
    start_entry(state, entry_id, Some((job_id, status))).await
}

async fn start_entry(
    state: &AppState,
    entry_id: i64,
    retry: Option<(i64, JobStatus)>,
) -> Result<()> {
    let db = &state.db;
    let settings = settings::load(db).await?;
    settings.output_dir()?;
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let entry: Entry = sqlx::query_as("SELECT * FROM entries WHERE id = ?")
        .bind(entry_id)
        .fetch_optional(&mut *tx)
        .await?
        .context("entry not found")?;
    match entry.status {
        EntryStatus::Generating => bail!("entry {} is already generating", entry.number),
        EntryStatus::Accepted => bail!("entry {} is accepted; reopen it first", entry.number),
        EntryStatus::ImagesAccepted => bail!("entry {} has accepted images", entry.number),
        EntryStatus::ModelReview => bail!("entry {} is waiting for model review", entry.number),
        _ => {}
    }
    let latest = db::latest_iteration(&mut *tx, entry_id).await?;
    let latest_job = match &latest {
        Some(iteration)
            if entry.status == EntryStatus::Failed
                || iteration.status == IterationStatus::Failed
                || retry.is_some() =>
        {
            db::job_of(&mut *tx, iteration.id).await?
        }
        _ => None,
    };
    if let Some((id, status)) = retry {
        let current = latest_job.as_ref().map(|job| (job.id, job.status));
        if entry.status != EntryStatus::Failed || current != Some((id, status)) {
            bail!("job {id} is no longer the entry's latest failed job");
        }
    }
    let now = db::now();
    if entry.status == EntryStatus::Failed
        && let Some(job) = &latest_job
        && matches!(
            job.step,
            JobStep::Finalize | JobStep::Models | JobStep::Character
        )
    {
        state.cancel_requests.lock().unwrap().remove(&job.id);
        sqlx::query("UPDATE jobs SET status = 'queued', error = NULL, attempts = attempts + 1, updated_at = ? WHERE id = ?")
            .bind(&now).bind(job.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE entries SET status = 'generating', updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        state.emit(entry_id).await;
        state.wake.notify_one();
        return Ok(());
    }
    let iteration_id = match latest {
        Some(iteration) if iteration.status == IterationStatus::Failed => {
            // Retry. If no image exists yet, pick up configuration changes made since.
            let images_done = db::images_of(&mut *tx, iteration.id)
                .await?
                .iter()
                .any(|image| image.status == ImageStatus::Done);
            if !images_done {
                let (config, _) = resolve(state, &settings, &entry)?;
                sqlx::query("DELETE FROM images WHERE iteration_id = ?")
                    .bind(iteration.id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE iterations SET configuration = ? WHERE id = ?")
                    .bind(serde_json::to_string(&config)?)
                    .bind(iteration.id)
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("UPDATE iterations SET status = ?, error = NULL WHERE id = ?")
                .bind(IterationStatus::Generating)
                .bind(iteration.id)
                .execute(&mut *tx)
                .await?;
            if let Some(job) = &latest_job {
                // A stale cancel request must not stop the retried job.
                state.cancel_requests.lock().unwrap().remove(&job.id);
                sqlx::query(
                    "UPDATE jobs SET status = ?, error = NULL, attempts = attempts + 1, updated_at = ? WHERE id = ?",
                )
                .bind(JobStatus::Queued)
                .bind(&now)
                .bind(job.id)
                .execute(&mut *tx)
                .await?;
            }
            iteration.id
        }
        latest => {
            let (config, _) = resolve(state, &settings, &entry)?;
            let number = latest.map_or(1, |it| it.number + 1);
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO iterations (entry_id, number, title, description, configuration, status, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
            )
            .bind(entry_id)
            .bind(number)
            .bind(&entry.title)
            .bind(&entry.description)
            .bind(serde_json::to_string(&config)?)
            .bind(IterationStatus::Generating)
            .bind(&now)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO jobs (iteration_id, status, step, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(JobStatus::Queued)
            .bind(JobStep::Prompt)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            id
        }
    };
    sqlx::query("UPDATE entries SET status = 'generating', updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let metadata = write_metadata(state, iteration_id).await;
    state.emit(entry_id).await;
    state.wake.notify_one();
    if retry.is_none() {
        metadata?;
    } else if let Err(error) = metadata {
        tracing::warn!("could not write metadata for retried iteration {iteration_id}: {error:#}");
    }
    Ok(())
}

/// Writes `<entry>_<iteration>_meta.json` from the database state (docs/product.md §4.5).
pub async fn write_metadata(state: &AppState, iteration_id: i64) -> Result<()> {
    let _guard = state.metadata_write.lock().await;
    let db = &state.db;
    let settings = settings::load(db).await?;
    let iteration = db::iteration(db, iteration_id)
        .await?
        .context("iteration not found")?;
    let entry = db::entry(db, iteration.entry_id)
        .await?
        .context("entry not found")?;
    let concept = db::concept(db, entry.concept_id)
        .await?
        .context("concept not found")?;
    let images = db::images_of(db, iteration.id).await?;
    let models = db::models_of(db, iteration.id).await?;
    let character_outputs = if entry.entry_type == crate::character::EntryType::Character {
        crate::character::outputs(db, iteration.id).await?
    } else {
        Vec::new()
    };

    let input = iteration_input(db, &iteration).await?;
    let configuration: Value = serde_json::from_str(&iteration.configuration)?;
    let changes_made: Value = serde_json::from_str(&iteration.changes_made)?;
    let selected: Vec<i64> = images
        .iter()
        .filter(|i| i.selected)
        .map(|i| i.variant)
        .collect();
    let metadata = json!({
        "concept": concept.name,
        "entry": {
            "number": entry.number,
            "title": iteration.title,
            "description": iteration.description,
            "type": entry.entry_type,
            "animations": entry.animations,
        },
        "iteration": {
            "number": iteration.number,
            "status": iteration.status,
            "created_at": iteration.created_at,
            "completed_at": iteration.completed_at,
        },
        "input": input,
        "prompts": {
            "positive": iteration.positive_prompt,
            "negative": iteration.negative_prompt,
            "changes_made": changes_made,
        },
        "configuration": configuration,
        "review": { "selected_images": selected, "feedback": iteration.review_feedback },
        "images": images.iter().map(|image| json!({
            "number": image.variant,
            "filename": image.filename,
            "seed": image.seed,
            "status": image.status,
            "model_review_feedback": image.model_review_feedback,
            "models_discarded": image.models_discarded,
            "models": models.iter().filter(|model| model.image_id == image.id).map(|model| json!({
                "number": model.number,
                "filename": model.filename,
                "approved": model.approved,
                "review_selected": model.review_selected,
                "feedback": model.feedback,
                "reference_filename": model.reference_filename,
                "reference_prompt": model.reference_prompt,
                "reference_negative_prompt": model.reference_negative_prompt,
                "modly_model": model.modly_model,
                "texture_model": model.texture_run_id.as_ref().and(model.filename.as_ref()).map(|_| crate::providers::modly::TEXTURE_MODEL),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "error": iteration.error,
        "character_outputs": character_outputs,
    });
    let path = entry_path(&settings, &concept, &entry)?
        .join(output::meta_filename(entry.number, iteration.number));
    output::write_atomic(&path, serde_json::to_string_pretty(&metadata)?.as_bytes())
}

pub async fn iteration_input(db: &sqlx::SqlitePool, iteration: &db::Iteration) -> Result<Value> {
    if let Some(input) = &iteration.saved_input {
        return Ok(serde_json::from_str(input)?);
    }
    let previous: Option<db::Iteration> =
        sqlx::query_as("SELECT * FROM iterations WHERE entry_id = ? AND number = ?")
            .bind(iteration.entry_id)
            .bind(iteration.number - 1)
            .fetch_optional(db)
            .await?;
    Ok(match &previous {
        Some(prev) => {
            let selected: Vec<String> = db::images_of(db, prev.id)
                .await?
                .into_iter()
                .filter(|image| image.selected)
                .filter_map(|image| image.filename)
                .collect();
            json!({
                "previous_iteration": prev.number,
                "selected_images": selected,
                "feedback": prev.review_feedback,
            })
        }
        None => Value::Null,
    })
}
