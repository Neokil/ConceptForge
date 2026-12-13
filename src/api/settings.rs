//! Settings, connection tests and model/workflow discovery.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{ApiResult, AppStateRef};
use crate::providers::comfyui::ComfyUi;
use crate::providers::ollama::Ollama;
use crate::providers::{ImageProvider, LlmProvider};
use crate::settings::{self, Connection, Settings};
use crate::workflow::{self, WorkflowInfo};

pub async fn get(State(state): State<AppStateRef>) -> ApiResult<Json<Settings>> {
    Ok(Json(settings::load(&state.db).await?))
}

pub async fn put(
    State(state): State<AppStateRef>,
    Json(new): Json<Settings>,
) -> ApiResult<Json<Settings>> {
    settings::validate(&new)?;
    settings::save(&state.db, &new).await?;
    Ok(Json(new))
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct TestRequest {
    pub ollama: Connection,
    pub comfyui: Connection,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ServiceStatus {
    pub ok: bool,
    pub error: Option<String>,
    /// Ollama only: installed and currently loaded models.
    pub models: Vec<String>,
    pub loaded: Vec<String>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct TestResult {
    pub ollama: ServiceStatus,
    pub comfyui: ServiceStatus,
}

pub async fn test(Json(request): Json<TestRequest>) -> Json<TestResult> {
    let ollama = Ollama::new(&request.ollama);
    let (models, loaded) = tokio::join!(ollama.list_models(), ollama.loaded_models());
    let ollama = match (models, loaded) {
        (Ok(models), Ok(loaded)) => ServiceStatus {
            ok: true,
            error: None,
            models,
            loaded,
        },
        (Err(e), _) | (_, Err(e)) => ServiceStatus {
            ok: false,
            error: Some(format!("{e:#}")),
            models: vec![],
            loaded: vec![],
        },
    };
    let comfyui = match ComfyUi::new(&request.comfyui).system_stats().await {
        Ok(_) => ServiceStatus {
            ok: true,
            error: None,
            models: vec![],
            loaded: vec![],
        },
        Err(e) => ServiceStatus {
            ok: false,
            error: Some(format!("{e:#}")),
            models: vec![],
            loaded: vec![],
        },
    };
    Json(TestResult { ollama, comfyui })
}

pub async fn ollama_models(State(state): State<AppStateRef>) -> ApiResult<Json<Vec<String>>> {
    let settings = settings::load(&state.db).await?;
    Ok(Json(Ollama::new(&settings.ollama).list_models().await?))
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct WorkflowDetails {
    pub info: WorkflowInfo,
    /// Model key → options reported by ComfyUI (empty if ComfyUI is unreachable).
    pub model_options: BTreeMap<String, Vec<String>>,
    pub error: Option<String>,
}

pub async fn workflows(State(state): State<AppStateRef>) -> ApiResult<Json<Vec<WorkflowDetails>>> {
    let settings = settings::load(&state.db).await?;
    let comfy = ComfyUi::new(&settings.comfyui);
    let mut result = Vec::new();
    for workflow in workflow::list(&state.workflows_dir)? {
        let (model_options, error) = match comfy.model_options(&workflow).await {
            Ok(options) => (options, None),
            Err(e) => (BTreeMap::new(), Some(format!("{e:#}"))),
        };
        result.push(WorkflowDetails {
            info: workflow.info(),
            model_options,
            error,
        });
    }
    Ok(Json(result))
}
