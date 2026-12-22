//! The single background worker that processes generation jobs (docs/product.md §6).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::AppState;
use crate::db::{
    self, EntryStatus, ImageStatus, IterationStatus, Job, JobStatus, JobStep, ModelRevision,
};
use crate::generation::{self, EffectiveConfig};
use crate::model_quality::ModelQuality;
use crate::output;
use crate::providers::comfyui::ComfyUi;
use crate::providers::modly::{self, Modly, RunStatus};
use crate::providers::ollama::Ollama;
use crate::providers::{
    ImageProvider, LlmProvider, PreviousIteration, PromptContext, PromptOutput, WaitResult,
};
use crate::settings::{self, SeedMode};
use crate::workflow::{self, GenerationParams};

/// How often a lost ComfyUI prompt is resubmitted before the job fails.
const MAX_RESUBMITS: usize = 3;
const IDLE_VARIANT_DELAY: Duration = Duration::from_secs(60);

pub async fn run(state: Arc<AppState>) {
    let recovered_job =
        sqlx::query_scalar::<_, i64>("UPDATE jobs SET status = ? WHERE status = ? RETURNING id")
            .bind(JobStatus::Queued)
            .bind(JobStatus::Running)
            .fetch_all(&state.db)
            .await;
    let mut recovered_job = match recovered_job {
        Ok(ids) => ids.into_iter().min(),
        Err(e) => {
            tracing::error!("recovering jobs: {e}");
            None
        }
    };
    // ComfyUI may still hold models from before; free them before the first LLM call.
    let mut comfy_used = true;
    let mut modly_used = true;
    let mut active_concept: Option<i64> = None;
    let mut idle_since = None;
    loop {
        let job: sqlx::Result<Option<(i64, i64)>> = sqlx::query_as(
            "SELECT j.id, e.concept_id FROM jobs j
             JOIN iterations i ON i.id = j.iteration_id JOIN entries e ON e.id = i.entry_id
             WHERE j.status = 'queued'
              ORDER BY (j.id IS ?) DESC, (j.idle_model_id IS NOT NULL), j.auto_retries, (e.concept_id IS ?) DESC, e.concept_id,
                 CASE j.step WHEN 'prompt' THEN 0 WHEN 'images' THEN 1 WHEN 'finalize' THEN 2 ELSE 3 END,
                 j.id LIMIT 1",
        )
        .bind(recovered_job)
        .bind(active_concept)
        .fetch_optional(&state.db)
        .await;
        match job {
            Ok(Some((job_id, concept_id))) => {
                // Claim the job; it may have been cancelled since it was loaded.
                let claimed = sqlx::query_as::<_, Job>(
                    "UPDATE jobs SET status = ?, updated_at = ? WHERE id = ? AND status = ?
                     AND (idle_model_id IS NULL OR id IS ? OR NOT EXISTS (
                         SELECT 1 FROM jobs WHERE status = 'queued' AND idle_model_id IS NULL
                     )) RETURNING *",
                )
                .bind(JobStatus::Running)
                .bind(db::now())
                .bind(job_id)
                .bind(JobStatus::Queued)
                .bind(recovered_job)
                .fetch_optional(&state.db)
                .await;
                let job = match claimed {
                    Ok(Some(job)) => job,
                    Ok(None) => continue,
                    Err(e) => {
                        tracing::error!("claiming job {job_id}: {e}");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                recovered_job = None;
                if job.idle_model_id.is_none() {
                    idle_since = None;
                    active_concept = Some(concept_id);
                }
                let _gpu = state.gpu.lock().await;
                // Dropping `process` on cancellation aborts any request in flight.
                let process = process(&state, &job, &mut comfy_used, &mut modly_used);
                let result = if matches!(
                    job.step,
                    JobStep::Finalize | JobStep::Models | JobStep::Character
                ) {
                    // Modly cancellation is checked between requests, so a submitted run ID
                    // is saved before the worker handles the cancellation.
                    Some(process.await)
                } else {
                    tokio::select! {
                        result = process => Some(result),
                        _ = cancel_requested(&state, job.id) => None,
                    }
                };
                let requested = state.cancel_requests.lock().unwrap().remove(&job.id);
                let cancelled = result.is_none() || (requested && !matches!(result, Some(Ok(()))));
                let outcome = match result {
                    Some(Ok(())) if !cancelled => Ok(()),
                    Some(Err(e)) if !cancelled => {
                        let error = format!("{e:#}");
                        tracing::warn!("job {} failed: {error}", job.id);
                        match retry_later(&state, &job, &error).await {
                            Ok(true) => Ok(()),
                            Ok(false) => fail(&state, &job, JobStatus::Failed, &error).await,
                            Err(retry_error) => {
                                tracing::error!("requeueing job {}: {retry_error:#}", job.id);
                                fail(&state, &job, JobStatus::Failed, &error).await
                            }
                        }
                    }
                    _ => cancel(&state, &job).await,
                };
                if let Err(e) = outcome {
                    tracing::error!("recording the end of job {}: {e:#}", job.id);
                }
            }
            Ok(None) => {
                active_concept = None;
                let idle_for = idle_since
                    .get_or_insert_with(tokio::time::Instant::now)
                    .elapsed();
                if idle_for >= IDLE_VARIANT_DELAY {
                    match maybe_enqueue_idle(&state).await {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(error) => tracing::warn!("could not queue idle model draft: {error:#}"),
                    }
                }
                tokio::select! {
                    _ = state.wake.notified() => {}
                    _ = tokio::time::sleep(
                        if idle_for < IDLE_VARIANT_DELAY { IDLE_VARIANT_DELAY - idle_for }
                        else { Duration::from_secs(30) },
                    ) => {}
                }
            }
            Err(e) => {
                tracing::error!("loading jobs: {e}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

async fn maybe_enqueue_idle(state: &AppState) -> Result<bool> {
    let settings = settings::load(&state.db).await?;
    if !settings.idle_model_variants
        || Modly::new(settings.modly.http_url())
            .health()
            .await
            .is_err()
    {
        return Ok(false);
    }
    crate::idle_models::enqueue(&state.db).await
}

fn is_cancel_requested(state: &AppState, job_id: i64) -> bool {
    state.cancel_requests.lock().unwrap().contains(&job_id)
}

pub(crate) async fn cancel_requested(state: &AppState, job_id: i64) {
    while !is_cancel_requested(state, job_id) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Stops a job: removes its submitted prompts from ComfyUI and marks it cancelled.
/// Generated images are kept; a retry continues with the missing ones.
pub async fn cancel(state: &AppState, job: &Job) -> Result<()> {
    if job.step == JobStep::Character {
        if let Err(error) = crate::character_worker::cancel(state, job).await {
            tracing::warn!("could not cancel character provider run: {error:#}");
        }
        return fail(state, job, JobStatus::Cancelled, "Cancelled by user").await;
    }
    if job.step == JobStep::Models {
        let settings = settings::load(&state.db).await?;
        for model in db::models_of(&state.db, job.iteration_id)
            .await?
            .into_iter()
            .filter(|model| job.idle_model_id.map_or(!model.idle, |id| model.id == id))
        {
            if model.filename.is_none()
                && let (Some(base), Some(id)) = (
                    model.modly_base_url,
                    model.texture_run_id.or(model.modly_run_id),
                )
                && let Err(e) = Modly::new(base).cancel(&id).await
            {
                tracing::warn!("could not cancel Modly run {id}: {e:#}");
            }
            if model.reference_filename.is_none()
                && let Some(id) = model.comfyui_prompt_id
            {
                if let Err(e) = ComfyUi::new(&settings.comfyui).cancel(&id).await {
                    tracing::warn!("could not cancel ComfyUI reference {id}: {e:#}");
                }
                sqlx::query("UPDATE model_revisions SET comfyui_prompt_id = NULL WHERE id = ?")
                    .bind(model.id)
                    .execute(&state.db)
                    .await?;
            }
        }
        return fail(state, job, JobStatus::Cancelled, "Cancelled by user").await;
    }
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

async fn process(
    state: &AppState,
    job: &Job,
    comfy_used: &mut bool,
    modly_used: &mut bool,
) -> Result<()> {
    let iteration = db::iteration(&state.db, job.iteration_id)
        .await?
        .context("iteration not found")?;
    state.emit(iteration.entry_id).await;
    if *modly_used && matches!(job.step, JobStep::Prompt | JobStep::Images) {
        let settings = settings::load(&state.db).await?;
        if let Err(e) = Modly::new(settings.modly.http_url()).unload().await {
            tracing::warn!("could not free Modly memory: {e:#}");
        }
        *modly_used = false;
    }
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
        JobStep::Finalize => {
            let entry = db::entry(&state.db, iteration.entry_id)
                .await?
                .context("entry not found")?;
            crate::approval::finalize(state, job.id, &iteration, &entry).await?;
            state.emit(entry.id).await;
            return Ok(());
        }
        JobStep::Models => {
            models_step(state, job, &iteration, comfy_used, modly_used).await?;
            generation::write_metadata(state, iteration.id).await?;
            if job.idle_model_id.is_some() {
                update_job(state, job.id, JobStatus::Done, JobStep::Models, 1.0).await?;
                state.emit(iteration.entry_id).await;
                return Ok(());
            }
            let mut tx = state.db.begin().await?;
            let now = db::now();
            sqlx::query(
                "UPDATE jobs SET status = 'done', progress = 1, updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(job.id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE entries SET status = 'model_review', updated_at = ? WHERE id = ? AND status = 'generating'
                 AND NOT EXISTS (SELECT 1 FROM jobs j JOIN iterations i ON i.id = j.iteration_id
                                 WHERE i.entry_id = entries.id AND j.step = 'models' AND j.idle_model_id IS NULL
                                   AND j.status IN ('queued', 'running'))",
            )
                .bind(&now)
                .bind(iteration.entry_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            state.emit(iteration.entry_id).await;
            return Ok(());
        }
        JobStep::Character => {
            return crate::character_worker::process(
                state, job, &iteration, comfy_used, modly_used,
            )
            .await;
        }
    }
    generation::write_metadata(state, iteration.id).await?;
    state.emit(iteration.entry_id).await;
    Ok(())
}

async fn models_step(
    state: &AppState,
    job: &Job,
    iteration: &db::Iteration,
    comfy_used: &mut bool,
    modly_used: &mut bool,
) -> Result<()> {
    let db = &state.db;
    let settings = settings::load(db).await?;
    let entry = db::entry(db, iteration.entry_id)
        .await?
        .context("entry not found")?;
    let quality = entry
        .model_quality
        .resolve(&entry.title, &entry.description);
    if job.idle_model_id.is_some()
        && (!settings.idle_model_variants || entry.status != EntryStatus::ModelReview)
    {
        return Ok(());
    }
    let concept = db::concept(db, entry.concept_id)
        .await?
        .context("concept not found")?;
    let dir = generation::entry_path(&settings, &concept, &entry)?;
    if job.idle_model_id.is_none() {
        sqlx::query(
            "INSERT INTO model_revisions (image_id, number, created_at)
             SELECT img.id, 1, ? FROM images img WHERE img.iteration_id = ? AND img.selected
             AND img.status = 'done' AND NOT img.models_discarded
             AND NOT EXISTS (SELECT 1 FROM model_revisions WHERE image_id = img.id)",
        )
        .bind(db::now())
        .bind(iteration.id)
        .execute(db)
        .await?;
    }
    let models = db::models_of(db, iteration.id).await?;
    let idle_image = job
        .idle_model_id
        .and_then(|id| models.iter().find(|m| m.id == id).map(|m| m.image_id));
    let images: Vec<_> = db::images_of(db, iteration.id)
        .await?
        .into_iter()
        .filter(|image| {
            image.selected
                && !image.models_discarded
                && image.status == ImageStatus::Done
                && idle_image.is_none_or(|id| image.id == id)
        })
        .collect();
    let total = images.len() as f64;
    let mut errors = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let Some(model) = models
            .iter()
            .find(|m| m.image_id == image.id && job.idle_model_id.map_or(!m.idle, |id| m.id == id))
        else {
            continue;
        };
        if model.filename.is_some() || models.iter().any(|m| m.image_id == image.id && m.approved) {
            continue;
        }
        anyhow::ensure!(!is_cancel_requested(state, job.id), "Cancelled by user");
        let report = &mut |progress: f64| {
            state.emit_progress(
                entry.id,
                entry.concept_id,
                job,
                JobStep::Models,
                (index as f64 + progress) / total,
            );
        };
        let result = async {
            let original = image
                .filename
                .as_deref()
                .context("selected image has no file")?;
            let base = models.iter().find(|m| Some(m.id) == model.based_on);
            let source = base
                .and_then(|m| m.reference_filename.as_deref())
                .unwrap_or(original);
            let stem = format!(
                "{}_image-{}_model-{}",
                output::file_prefix(entry.number, iteration.number),
                image.variant,
                model.number
            );
            let reference = if model.reference_filename.is_none() && model.feedback.is_some() {
                if *modly_used {
                    if let Err(e) = Modly::new(settings.modly.http_url()).unload().await {
                        tracing::warn!("could not free Modly memory: {e:#}");
                    }
                    *modly_used = false;
                }
                Some(
                    revise_reference(
                        state,
                        model,
                        ReferenceInput {
                            job_id: job.id,
                            iteration,
                            base,
                            source: &dir.join(source),
                            stem: &stem,
                            settings: &settings,
                        },
                        comfy_used,
                        report,
                    )
                    .await?,
                )
            } else {
                model.reference_filename.clone()
            };
            if *comfy_used {
                match ComfyUi::new(&settings.comfyui).free_memory().await {
                    Ok(()) => *comfy_used = false,
                    Err(e) => tracing::warn!("could not free ComfyUI memory: {e:#}"),
                }
            }
            *modly_used = true;
            let filename = reference.as_deref().unwrap_or(source);
            let mut model_progress = |p| {
                if model.feedback.is_some() {
                    report(0.3 + p * 0.7);
                } else {
                    report(p);
                }
            };
            let bytes = model_bytes(
                state,
                job.id,
                &settings,
                &dir.join(filename),
                model,
                quality,
                &mut model_progress,
            )
            .await?;
            Ok::<_, anyhow::Error>((format!("{stem}.glb"), bytes))
        }
        .await;
        anyhow::ensure!(!is_cancel_requested(state, job.id), "Cancelled by user");
        let (model_filename, bytes) = match result {
            Ok(result) => result,
            Err(error) => {
                errors.push(format!("Variant {}: {error:#}", image.variant));
                continue;
            }
        };
        let path = dir.join(&model_filename);
        output::write_atomic(&path, &bytes)?;
        let saved = sqlx::query(
            "UPDATE model_revisions SET filename = ? WHERE id = ?
             AND EXISTS (SELECT 1 FROM images img WHERE img.id = model_revisions.image_id AND NOT img.models_discarded)
             AND (
                 NOT ? OR NOT EXISTS (SELECT 1 FROM model_revisions m WHERE m.image_id = ? AND m.approved))",
        )
            .bind(&model_filename)
            .bind(model.id)
            .bind(job.idle_model_id.is_some())
            .bind(image.id)
            .execute(db)
            .await?;
        if saved.rows_affected() == 0 {
            output::remove_file(&path)?;
            continue;
        }
        update_job(
            state,
            job.id,
            JobStatus::Running,
            JobStep::Models,
            (index + 1) as f64 / total,
        )
        .await?;
        generation::write_metadata(state, iteration.id).await?;
        state.emit(entry.id).await;
    }
    anyhow::ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

struct ReferenceInput<'a> {
    job_id: i64,
    iteration: &'a db::Iteration,
    base: Option<&'a ModelRevision>,
    source: &'a std::path::Path,
    stem: &'a str,
    settings: &'a settings::Settings,
}

async fn revise_reference(
    state: &AppState,
    model: &ModelRevision,
    input: ReferenceInput<'_>,
    comfy_used: &mut bool,
    report: &mut (dyn FnMut(f64) + Send),
) -> Result<String> {
    let ReferenceInput {
        job_id,
        iteration,
        base,
        source,
        stem,
        settings,
    } = input;
    let config: EffectiveConfig = serde_json::from_str(&iteration.configuration)?;
    let workflow = workflow::load(&state.workflows_dir, &config.workflow)?;
    let comfy = ComfyUi::new(&settings.comfyui);
    let (positive_prompt, negative_prompt) = match &model.reference_prompt {
        Some(prompt) => (prompt.clone(), model.reference_negative_prompt.clone()),
        None => {
            if *comfy_used {
                comfy.free_memory().await?;
                *comfy_used = false;
            }
            let previous = PreviousIteration {
                positive_prompt: base.and_then(|m| m.reference_prompt.clone())
                    .or_else(|| iteration.positive_prompt.clone()).unwrap_or_default(),
                negative_prompt: base.and_then(|m| m.reference_negative_prompt.clone())
                    .or_else(|| iteration.negative_prompt.clone()),
                images: vec![(tokio::fs::read(source).await.context("reading the previous model reference")?, true)],
                feedback: model.feedback.as_ref().map(|feedback| format!(
                    "This feedback concerns the 3D mesh generated from the reference. Change the visible shape, proportions or materials in a new single-view reference to address it, and preserve the rest of the asset. Feedback: {feedback}"
                )),
            };
            let ctx = PromptContext {
                title: iteration.title.clone(),
                description: iteration.description.clone(),
                previous: Some(previous),
                negative_prompt_supported: workflow.mapping.negative_prompt.is_some(),
                exclude_ground: settings.exclude_ground,
                character_front: false,
            };
            let prompt = Ollama::new(&settings.ollama)
                .generate_prompt(&config.prompt_llm, &ctx)
                .await?;
            sqlx::query("UPDATE model_revisions SET reference_prompt = ?, reference_negative_prompt = ? WHERE id = ?")
                .bind(&prompt.positive_prompt).bind(&prompt.negative_prompt).bind(model.id)
                .execute(&state.db).await?;
            (prompt.positive_prompt, prompt.negative_prompt)
        }
    };
    let params = GenerationParams {
        positive_prompt,
        negative_prompt,
        seed: seed_for(&SeedMode::Random, 1),
        width: config.width,
        height: config.height,
        steps: config.steps,
        guidance: config.guidance,
        models: config.models,
    };
    let mut existing = model.comfyui_prompt_id.clone();
    for _ in 0..MAX_RESUBMITS {
        anyhow::ensure!(!is_cancel_requested(state, job_id), "Cancelled by user");
        let id = match existing.take() {
            Some(id) => id,
            None => {
                let id = comfy.submit(&workflow.build(&params)?).await?;
                sqlx::query("UPDATE model_revisions SET comfyui_prompt_id = ? WHERE id = ?")
                    .bind(&id)
                    .bind(model.id)
                    .execute(&state.db)
                    .await?;
                id
            }
        };
        *comfy_used = true;
        let mut reference_progress = |p| report(p * 0.3);
        let result = tokio::select! {
            result = comfy.wait(&id, &mut reference_progress) => result,
            _ = cancel_requested(state, job_id) => bail!("Cancelled by user"),
        };
        match result {
            Ok(WaitResult::Done(generated)) => {
                let ext = output::image_extension(&generated.bytes)
                    .context("invalid model reference image")?;
                let filename = format!("{stem}_reference.{ext}");
                let dir = source
                    .parent()
                    .context("model reference has no output folder")?;
                output::write_atomic(&dir.join(&filename), &generated.bytes)?;
                sqlx::query("UPDATE model_revisions SET reference_filename = ?, comfyui_prompt_id = NULL WHERE id = ?")
                    .bind(&filename).bind(model.id).execute(&state.db).await?;
                return Ok(filename);
            }
            Ok(WaitResult::Lost) => continue,
            Err(error) => {
                sqlx::query("UPDATE model_revisions SET comfyui_prompt_id = NULL WHERE id = ?")
                    .bind(model.id)
                    .execute(&state.db)
                    .await?;
                return Err(error);
            }
        }
    }
    bail!("ComfyUI lost the model reference generation")
}

async fn model_bytes(
    state: &AppState,
    job_id: i64,
    settings: &settings::Settings,
    source: &std::path::Path,
    model: &ModelRevision,
    quality: ModelQuality,
    report: &mut (dyn FnMut(f64) + Send),
) -> Result<Vec<u8>> {
    let modly = Modly::new(
        model
            .modly_base_url
            .clone()
            .unwrap_or_else(|| settings.modly.http_url()),
    );
    let game_assets = settings.modly_game_assets || model.texture_run_id.is_some();
    let run = ModlyRun {
        state,
        job_id,
        modly: &modly,
        model_id: model.id,
    };
    let mut texture_progress = |progress| report(0.65 + 0.35 * progress);
    if let Some(id) = &model.texture_run_id
        && let Some(path) = run
            .wait(id, ModlyStage::Texture, &mut texture_progress)
            .await?
    {
        return run.download_textured(&path).await;
    }

    // A prepared mesh can be reused only at its original budget. Meshes saved
    // before quality settings used the standard budget.
    let mesh_quality = model.model_quality.unwrap_or(ModelQuality::Standard);
    let cached_mesh = model
        .game_mesh_path
        .as_ref()
        .filter(|_| mesh_quality == quality);
    if game_assets {
        sqlx::query(
            "UPDATE model_revisions SET model_quality = ?, game_mesh_path = ? WHERE id = ?",
        )
        .bind(quality)
        .bind(cached_mesh)
        .bind(model.id)
        .execute(&state.db)
        .await?;
    }
    let mesh_path = if game_assets && let Some(path) = cached_mesh {
        path.clone()
    } else {
        let geometry = run
            .geometry(settings, source, model.modly_run_id.as_deref(), &mut |p| {
                report(if game_assets { 0.55 * p } else { p });
            })
            .await?;
        if !game_assets {
            return modly.download(&geometry).await;
        }
        anyhow::ensure!(!is_cancel_requested(state, job_id), "Cancelled by user");
        report(0.55);
        let path = modly
            .prepare_for_game(&geometry, quality.target_faces())
            .await?;
        sqlx::query("UPDATE model_revisions SET game_mesh_path = ? WHERE id = ?")
            .bind(&path)
            .bind(model.id)
            .execute(&state.db)
            .await?;
        path
    };
    report(0.65);
    let (filename, image) = model_source(source).await?;
    anyhow::ensure!(!is_cancel_requested(state, job_id), "Cancelled by user");
    let (texture_resolution, texture_size) = quality.texture();
    let id = modly.submit(filename, image, modly::TEXTURE_MODEL, serde_json::json!({
        "remesh": "none", "mesh_path": mesh_path, "texture_resolution": texture_resolution, "texture_size": texture_size,
    })).await?;
    sqlx::query("UPDATE model_revisions SET texture_run_id = ? WHERE id = ?")
        .bind(&id)
        .bind(model.id)
        .execute(&state.db)
        .await?;
    let path = run
        .wait(&id, ModlyStage::Texture, &mut |p| report(0.65 + 0.35 * p))
        .await?
        .context("Modly lost the texture bake")?;
    run.download_textured(&path).await
}

async fn model_source(source: &std::path::Path) -> Result<(String, Vec<u8>)> {
    let filename = source
        .file_name()
        .context("selected image has no file")?
        .to_string_lossy()
        .into_owned();
    let bytes = tokio::fs::read(source)
        .await
        .with_context(|| format!("reading selected image {filename}"))?;
    Ok((filename, bytes))
}

#[derive(Clone, Copy)]
enum ModlyStage {
    Geometry,
    Texture,
}

struct ModlyRun<'a> {
    state: &'a AppState,
    job_id: i64,
    modly: &'a Modly,
    model_id: i64,
}

impl ModlyRun<'_> {
    async fn geometry(
        &self,
        settings: &settings::Settings,
        source: &std::path::Path,
        existing: Option<&str>,
        report: &mut (dyn FnMut(f64) + Send),
    ) -> Result<String> {
        if let Some(id) = existing
            && let Some(path) = self.wait(id, ModlyStage::Geometry, report).await?
        {
            return Ok(path);
        }
        let (filename, image) = model_source(source).await?;
        anyhow::ensure!(
            !is_cancel_requested(self.state, self.job_id),
            "Cancelled by user"
        );
        let id = self
            .modly
            .submit(
                filename,
                image,
                &settings.modly_model,
                serde_json::json!({
                    "remesh": "none",
                }),
            )
            .await?;
        sqlx::query("UPDATE model_revisions SET modly_run_id = ?, modly_base_url = ?, modly_model = ? WHERE id = ?")
            .bind(&id).bind(&self.modly.base).bind(&settings.modly_model).bind(self.model_id)
            .execute(&self.state.db).await?;
        self.wait(&id, ModlyStage::Geometry, report)
            .await?
            .context("Modly lost the generation")
    }

    async fn clear_run(&self, stage: ModlyStage) -> Result<()> {
        let query = match stage {
            ModlyStage::Geometry => {
                "UPDATE model_revisions SET modly_run_id = NULL, modly_base_url = NULL WHERE id = ?"
            }
            ModlyStage::Texture => "UPDATE model_revisions SET texture_run_id = NULL WHERE id = ?",
        };
        sqlx::query(query)
            .bind(self.model_id)
            .execute(&self.state.db)
            .await?;
        Ok(())
    }

    async fn download_textured(&self, path: &str) -> Result<Vec<u8>> {
        let bytes = self.modly.download(path).await?;
        match modly::has_baked_color(&bytes) {
            Ok(true) => Ok(bytes),
            result => {
                self.clear_run(ModlyStage::Texture).await?;
                result.context("checking Modly's texture bake")?;
                bail!("Modly's game-asset GLB has no embedded base-color texture")
            }
        }
    }

    async fn wait(
        &self,
        id: &str,
        stage: ModlyStage,
        report: &mut (dyn FnMut(f64) + Send),
    ) -> Result<Option<String>> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
        loop {
            anyhow::ensure!(
                !is_cancel_requested(self.state, self.job_id),
                "Cancelled by user"
            );
            let Some(run) = self.modly.status(id).await? else {
                self.clear_run(stage).await?;
                return Ok(None);
            };
            match run.status {
                RunStatus::Pending | RunStatus::Running => {
                    report((run.progress / 100.0).clamp(0.0, 1.0))
                }
                RunStatus::Done => {
                    let path = run
                        .output_url
                        .context("Modly completed without an output file")?;
                    return Ok(Some(path));
                }
                RunStatus::Cancelled | RunStatus::Interrupted => {
                    self.clear_run(stage).await?;
                    return Ok(None);
                }
                RunStatus::Error => {
                    self.clear_run(stage).await?;
                    let step = match stage {
                        ModlyStage::Geometry => "generation",
                        ModlyStage::Texture => "texture bake",
                    };
                    bail!(
                        "Modly {step} failed: {}",
                        run.error.as_deref().unwrap_or("unknown error")
                    );
                }
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "Modly generation timed out"
            );
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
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
        exclude_ground: settings.exclude_ground,
        character_front: entry.entry_type == crate::character::EntryType::Character,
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

/// How often a job that failed for a transient reason is queued again on its own.
const AUTO_RETRIES: i64 = 3;

/// Network drops, timeouts and busy servers can succeed on another try; bad input and
/// unsupported rigs cannot.
fn is_transient(error: &str) -> bool {
    let error = error.to_lowercase();
    const PERMANENT: [&str; 4] = [
        "could not be mapped",
        "could not animate",
        "cancelled",
        "invalid",
    ];
    const TRANSIENT: [&str; 10] = [
        "error sending request",
        "connection closed",
        "connection reset",
        "connection refused",
        "timed out",
        "timeout",
        "unexpected eof",
        "bad gateway",
        "service unavailable",
        "error decoding response body",
    ];
    !PERMANENT.iter().any(|text| error.contains(text))
        && TRANSIENT.iter().any(|text| error.contains(text))
}

/// Queues a job that failed for a transient reason again behind all fresh jobs.
/// Returns whether it was requeued (false: the failure is final).
async fn retry_later(state: &AppState, job: &Job, error: &str) -> Result<bool> {
    if job.idle_model_id.is_some() || !is_transient(error) {
        return Ok(false);
    }
    let requeued = sqlx::query(
        "UPDATE jobs SET status = 'queued', error = NULL, attempts = attempts + 1,
                auto_retries = auto_retries + 1, updated_at = ?
         WHERE id = ? AND auto_retries < ?",
    )
    .bind(db::now())
    .bind(job.id)
    .bind(AUTO_RETRIES)
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1;
    if requeued {
        tracing::info!(
            "job {} will be retried automatically after: {error}",
            job.id
        );
        let entry_id: i64 = sqlx::query_scalar("SELECT entry_id FROM iterations WHERE id = ?")
            .bind(job.iteration_id)
            .fetch_one(&state.db)
            .await?;
        state.emit(entry_id).await;
    }
    Ok(requeued)
}

async fn fail(state: &AppState, job: &Job, status: JobStatus, error: &str) -> Result<()> {
    let db = &state.db;
    let mut tx = db.begin().await?;
    sqlx::query("UPDATE jobs SET status = ?, error = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(error)
        .bind(db::now())
        .bind(job.id)
        .execute(&mut *tx)
        .await?;
    if matches!(job.step, JobStep::Prompt | JobStep::Images) {
        sqlx::query("UPDATE iterations SET status = ?, error = ? WHERE id = ?")
            .bind(IterationStatus::Failed)
            .bind(error)
            .bind(job.iteration_id)
            .execute(&mut *tx)
            .await?;
    }
    let entry_id: i64 = sqlx::query_scalar("SELECT entry_id FROM iterations WHERE id = ?")
        .bind(job.iteration_id)
        .fetch_one(&mut *tx)
        .await?;
    // A failed clip is shown on the clip itself; it must not block the other clips.
    let clip_failure: bool = job.step == JobStep::Character
        && sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM character_outputs WHERE job_id = ? AND kind = 'animation')",
        )
        .bind(job.id)
        .fetch_one(&mut *tx)
        .await?;
    if clip_failure {
        if let Some(entry) = db::entry(db, entry_id).await? {
            let settled =
                crate::character::settled_status(&mut tx, &entry, job.iteration_id, job.id).await?;
            sqlx::query("UPDATE entries SET status = ?, updated_at = ? WHERE id = ?")
                .bind(settled)
                .bind(db::now())
                .bind(entry_id)
                .execute(&mut *tx)
                .await?;
        }
    } else if job.idle_model_id.is_none() {
        sqlx::query("UPDATE entries SET status = 'failed', updated_at = ? WHERE id = ?")
            .bind(db::now())
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    state.emit(entry_id).await;
    generation::write_metadata(state, job.iteration_id).await?;
    Ok(())
}

#[cfg(test)]
mod retry_tests {
    use super::is_transient;

    #[test]
    fn only_transient_failures_are_retried() {
        assert!(is_transient("Variant 4: Modly generation timed out"));
        assert!(is_transient(
            "Variant 3: checking Modly generation: error sending request for url (http://x): connection closed before message completed"
        ));
        assert!(is_transient(
            "connecting to Ollama: error sending request: operation timed out"
        ));
        assert!(!is_transient(
            "Kimodo could not animate this rig: Required humanoid joints could not be mapped"
        ));
        assert!(!is_transient("Cancelled by user"));
        assert!(!is_transient("UniRig: out of memory"));
    }
}
