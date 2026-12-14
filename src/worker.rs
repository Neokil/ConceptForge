//! The single background worker that processes generation jobs (docs/product.md §6).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::AppState;
use crate::db::{self, EntryStatus, ImageStatus, IterationStatus, Job, JobStatus, JobStep};
use crate::generation::{self, EffectiveConfig};
use crate::output;
use crate::providers::comfyui::ComfyUi;
use crate::providers::ollama::Ollama;
use crate::providers::{
    ImageProvider, LlmProvider, PreviousIteration, PromptContext, PromptOutput, WaitResult,
};
use crate::settings::{self, SeedMode};
use crate::workflow::{self, GenerationParams};

/// How often a lost ComfyUI prompt is resubmitted before the job fails.
const MAX_RESUBMITS: usize = 3;

pub async fn run(state: Arc<AppState>) {
    if let Err(e) = sqlx::query("UPDATE jobs SET status = ? WHERE status = ?")
        .bind(JobStatus::Queued)
        .bind(JobStatus::Running)
        .execute(&state.db)
        .await
    {
        tracing::error!("recovering jobs: {e}");
    }
    // ComfyUI may still hold models from before; free them before the first LLM call.
    let mut comfy_used = true;
    loop {
        let job: sqlx::Result<Option<Job>> = sqlx::query_as(
            "SELECT * FROM jobs WHERE status = ? ORDER BY CASE step WHEN 'prompt' THEN 0 ELSE 1 END, id LIMIT 1",
        )
        .bind(JobStatus::Queued)
        .fetch_optional(&state.db)
        .await;
        match job {
            Ok(Some(job)) => {
                // Claim the job; it may have been cancelled since it was loaded.
                let claimed = sqlx::query(
                    "UPDATE jobs SET status = ?, updated_at = ? WHERE id = ? AND status = ?",
                )
                .bind(JobStatus::Running)
                .bind(db::now())
                .bind(job.id)
                .bind(JobStatus::Queued)
                .execute(&state.db)
                .await
                .map(|r| r.rows_affected() == 1);
                if !matches!(claimed, Ok(true)) {
                    continue;
                }
                // Dropping `process` on cancellation aborts any request in flight.
                let result = tokio::select! {
                    result = process(&state, &job, &mut comfy_used) => Some(result),
                    _ = cancel_requested(&state, job.id) => None,
                };
                let cancelled = result.is_none() || is_cancel_requested(&state, job.id);
                let outcome = match result {
                    Some(Ok(())) if !cancelled => Ok(()),
                    Some(Err(e)) if !cancelled => {
                        tracing::warn!("job {} failed: {e:#}", job.id);
                        fail(&state, &job, JobStatus::Failed, &format!("{e:#}")).await
                    }
                    _ => cancel(&state, &job).await,
                };
                if let Err(e) = outcome {
                    tracing::error!("recording the end of job {}: {e:#}", job.id);
                }
                state.cancel_requests.lock().unwrap().remove(&job.id);
            }
            Ok(None) => {
                tokio::select! {
                    _ = state.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
            }
            Err(e) => {
                tracing::error!("loading jobs: {e}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

fn is_cancel_requested(state: &AppState, job_id: i64) -> bool {
    state.cancel_requests.lock().unwrap().contains(&job_id)
}

async fn cancel_requested(state: &AppState, job_id: i64) {
    while !is_cancel_requested(state, job_id) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Stops a job: removes its submitted prompts from ComfyUI and marks it cancelled.
/// Generated images are kept; a retry continues with the missing ones.
pub async fn cancel(state: &AppState, job: &Job) -> Result<()> {
    let settings = settings::load(&state.db).await?;
    let comfy = ComfyUi::new(&settings.comfyui);
    for image in db::images_of(&state.db, job.iteration_id).await? {
        if image.status != ImageStatus::Submitted {
            continue;
        }
        if let Some(prompt_id) = &image.comfyui_prompt_id
            && let Err(e) = comfy.cancel(prompt_id).await
        {
            tracing::warn!("could not cancel ComfyUI prompt {prompt_id}: {e:#}");
        }
        sqlx::query("UPDATE images SET status = ?, comfyui_prompt_id = NULL WHERE id = ?")
            .bind(ImageStatus::Pending)
            .bind(image.id)
            .execute(&state.db)
            .await?;
    }
    fail(state, job, JobStatus::Cancelled, "Cancelled by user").await
}

async fn update_job(
    state: &AppState,
    job_id: i64,
    status: JobStatus,
    step: JobStep,
    progress: f64,
) -> Result<()> {
    sqlx::query("UPDATE jobs SET status = ?, step = ?, progress = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(step)
        .bind(progress)
        .bind(db::now())
        .bind(job_id)
        .execute(&state.db)
        .await?;
    Ok(())
}

async fn process(state: &AppState, job: &Job, comfy_used: &mut bool) -> Result<()> {
    update_job(state, job.id, JobStatus::Running, job.step, job.progress).await?;
    let iteration = db::iteration(&state.db, job.iteration_id)
        .await?
        .context("iteration not found")?;
    state.emit(iteration.entry_id).await;
    match job.step {
        JobStep::Prompt => {
            prompt_step(state, &iteration, comfy_used).await?;
            update_job(state, job.id, JobStatus::Queued, JobStep::Images, 0.0).await?;
        }
        JobStep::Images => {
            *comfy_used = true;
            images_step(state, job, &iteration).await?;
            finish(state, job, &iteration).await?;
        }
    }
    generation::write_metadata(state, iteration.id).await?;
    state.emit(iteration.entry_id).await;
    Ok(())
}

async fn prompt_step(
    state: &AppState,
    iteration: &db::Iteration,
    comfy_used: &mut bool,
) -> Result<()> {
    let db = &state.db;
    let settings = settings::load(db).await?;
    let config: EffectiveConfig = serde_json::from_str(&iteration.configuration)?;
    let workflow = workflow::load(&state.workflows_dir, &config.workflow)?;
    let entry = db::entry(db, iteration.entry_id)
        .await?
        .context("entry not found")?;
    let concept = db::concept(db, entry.concept_id)
        .await?
        .context("concept not found")?;
    let dir = generation::entry_path(&settings, &concept, &entry)?;

    let previous: Option<db::Iteration> =
        sqlx::query_as("SELECT * FROM iterations WHERE entry_id = ? AND number = ?")
            .bind(entry.id)
            .bind(iteration.number - 1)
            .fetch_optional(db)
            .await?;
    let previous = match previous {
        Some(prev) => {
            let mut images = Vec::new();
            for image in db::images_of(db, prev.id).await? {
                if let Some(filename) = &image.filename {
                    let bytes = std::fs::read(dir.join(filename))
                        .with_context(|| format!("reading previous image {filename}"))?;
                    images.push((bytes, image.selected));
                }
            }
            Some(PreviousIteration {
                positive_prompt: prev.positive_prompt.unwrap_or_default(),
                negative_prompt: prev.negative_prompt,
                images,
                feedback: prev.review_feedback,
            })
        }
        None => None,
    };
    let ctx = PromptContext {
        title: iteration.title.clone(),
        description: iteration.description.clone(),
        previous,
        negative_prompt_supported: workflow.mapping.negative_prompt.is_some(),
    };

    if *comfy_used {
        // Ollama and ComfyUI share the GPU: unload ComfyUI models first.
        match ComfyUi::new(&settings.comfyui).free_memory().await {
            Ok(()) => *comfy_used = false,
            Err(e) => tracing::warn!("could not free ComfyUI memory: {e:#}"),
        }
    }
    let PromptOutput {
        positive_prompt,
        negative_prompt,
        changes_made,
    } = Ollama::new(&settings.ollama)
        .generate_prompt(&config.prompt_llm, &ctx)
        .await?;
    sqlx::query("UPDATE iterations SET positive_prompt = ?, negative_prompt = ?, changes_made = ? WHERE id = ?")
        .bind(positive_prompt)
        .bind(negative_prompt)
        .bind(serde_json::to_string(&changes_made)?)
        .bind(iteration.id)
        .execute(db)
        .await?;
    Ok(())
}

fn seed_for(mode: &SeedMode, variant: u32) -> i64 {
    match mode {
        // Stay below 2^48 so seeds are exact in JavaScript and valid for all ComfyUI samplers.
        SeedMode::Random => (rand::random::<u64>() >> 16) as i64,
        SeedMode::Fixed { value } => value + i64::from(variant) - 1,
    }
}

async fn images_step(state: &AppState, job: &Job, iteration: &db::Iteration) -> Result<()> {
    let db = &state.db;
    let settings = settings::load(db).await?;
    let config: EffectiveConfig = serde_json::from_str(&iteration.configuration)?;
    let workflow = workflow::load(&state.workflows_dir, &config.workflow)?;
    let entry = db::entry(db, iteration.entry_id)
        .await?
        .context("entry not found")?;
    let concept = db::concept(db, entry.concept_id)
        .await?
        .context("concept not found")?;
    let dir = generation::entry_path(&settings, &concept, &entry)?;
    let comfy = ComfyUi::new(&settings.comfyui);

    let existing = db::images_of(db, iteration.id).await?;
    for variant in 1..=config.variants {
        if !existing
            .iter()
            .any(|image| image.variant == i64::from(variant))
        {
            sqlx::query(
                "INSERT INTO images (iteration_id, variant, seed, status, created_at) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(iteration.id)
            .bind(variant)
            .bind(seed_for(&config.seed, variant))
            .bind(ImageStatus::Pending)
            .bind(db::now())
            .execute(db)
            .await?;
        }
    }

    let images = db::images_of(db, iteration.id).await?;
    let total = images.len() as f64;
    for (index, image) in images.iter().enumerate() {
        if image.status == ImageStatus::Done {
            continue;
        }
        let params = GenerationParams {
            positive_prompt: iteration
                .positive_prompt
                .clone()
                .context("iteration has no prompt")?,
            negative_prompt: iteration.negative_prompt.clone(),
            seed: image.seed,
            width: config.width,
            height: config.height,
            steps: config.steps,
            guidance: config.guidance,
            models: config.models.clone(),
        };
        let mut prompt_id = image
            .comfyui_prompt_id
            .clone()
            .filter(|_| image.status == ImageStatus::Submitted);
        let mut resubmits = 0;
        let generated = loop {
            let id = match prompt_id.take() {
                Some(id) => id,
                None => {
                    if resubmits == MAX_RESUBMITS {
                        bail!("ComfyUI lost the generation {MAX_RESUBMITS} times");
                    }
                    resubmits += 1;
                    let id = comfy.submit(&workflow.build(&params)?).await?;
                    sqlx::query("UPDATE images SET comfyui_prompt_id = ?, status = ? WHERE id = ?")
                        .bind(&id)
                        .bind(ImageStatus::Submitted)
                        .bind(image.id)
                        .execute(db)
                        .await?;
                    id
                }
            };
            let mut report = |p: f64| {
                let progress = (index as f64 + p) / total;
                state.emit_progress(entry.id, entry.concept_id, job, JobStep::Images, progress);
            };
            match comfy.wait(&id, &mut report).await? {
                WaitResult::Done(generated) => break generated,
                WaitResult::Lost => continue,
            }
        };
        let ext = output::image_extension(&generated.bytes)
            .context("ComfyUI returned data that is not a PNG, JPEG or WebP image")?;
        let filename = output::image_filename(entry.number, iteration.number, image.variant, ext);
        output::write_atomic(&dir.join(&filename), &generated.bytes)?;
        sqlx::query("UPDATE images SET filename = ?, status = ? WHERE id = ?")
            .bind(&filename)
            .bind(ImageStatus::Done)
            .bind(image.id)
            .execute(db)
            .await?;
        let progress = (index + 1) as f64 / total;
        update_job(state, job.id, JobStatus::Running, JobStep::Images, progress).await?;
        generation::write_metadata(state, iteration.id).await?;
        state.emit(entry.id).await;
    }
    Ok(())
}

async fn finish(state: &AppState, job: &Job, iteration: &db::Iteration) -> Result<()> {
    let db = &state.db;
    sqlx::query("UPDATE iterations SET status = ?, completed_at = ? WHERE id = ?")
        .bind(IterationStatus::Review)
        .bind(db::now())
        .bind(iteration.id)
        .execute(db)
        .await?;
    update_job(state, job.id, JobStatus::Done, JobStep::Images, 1.0).await?;
    db::set_entry_status(db, iteration.entry_id, EntryStatus::Review).await?;
    Ok(())
}

async fn fail(state: &AppState, job: &Job, status: JobStatus, error: &str) -> Result<()> {
    let db = &state.db;
    sqlx::query("UPDATE jobs SET status = ?, error = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(error)
        .bind(db::now())
        .bind(job.id)
        .execute(db)
        .await?;
    sqlx::query("UPDATE iterations SET status = ?, error = ? WHERE id = ?")
        .bind(IterationStatus::Failed)
        .bind(error)
        .bind(job.iteration_id)
        .execute(db)
        .await?;
    let iteration = db::iteration(db, job.iteration_id)
        .await?
        .context("iteration not found")?;
    db::set_entry_status(db, iteration.entry_id, EntryStatus::Failed).await?;
    generation::write_metadata(state, iteration.id).await?;
    state.emit(iteration.entry_id).await;
    Ok(())
}
