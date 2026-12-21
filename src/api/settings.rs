//! Settings, connection tests and model/workflow discovery.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{ApiResult, AppStateRef};
use crate::providers::comfyui::ComfyUi;
use crate::providers::modly::Modly;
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

pub async fn set_idle_model_variants(
    State(state): State<AppStateRef>,
    Json(enabled): Json<bool>,
) -> ApiResult<Json<bool>> {
    settings::set_idle_model_variants(&state.db, enabled).await?;
    state.wake.notify_one();
    Ok(Json(enabled))
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct TestRequest {
    pub ollama: Connection,
    pub comfyui: Connection,
    #[serde(default = "default_modly")]
    pub modly: Connection,
}

fn default_modly() -> Connection {
    settings::defaults().modly.clone()
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ServiceStatus {
    pub ok: bool,
    pub error: Option<String>,
    /// Installed models (Ollama and Modly) and currently loaded models (Ollama).
    pub models: Vec<String>,
    pub loaded: Vec<String>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct TestResult {
    pub ollama: ServiceStatus,
    pub comfyui: ServiceStatus,
    pub modly: ServiceStatus,
}

pub async fn test(Json(request): Json<TestRequest>) -> Json<TestResult> {
    let ollama = Ollama::new(&request.ollama);
    let comfy = ComfyUi::new(&request.comfyui);
    let modly = Modly::new(request.modly.http_url());
    let (models, loaded, comfy_status, modly_models) = tokio::join!(
        ollama.list_models(),
        ollama.loaded_models(),
        comfy.system_stats(),
        modly.models()
    );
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
    let comfyui = match comfy_status {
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
    let modly = match modly_models {
        Ok(models) => ServiceStatus {
            ok: true,
            error: None,
            models,
            loaded: vec![],
        },
        Err(e) => ServiceStatus {
            ok: false,
            error: Some(format!("{e:#}")),
            models: vec![],
            loaded: vec![],
        },
    };
    Json(TestResult {
        ollama,
        comfyui,
        modly,
    })
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct Reachability {
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ServiceHealth {
    pub ollama: Reachability,
    pub comfyui: Reachability,
    pub modly: Reachability,
}

/// Quick reachability check of both services with the saved settings, for the status indicator.
pub async fn status(State(state): State<AppStateRef>) -> ApiResult<Json<ServiceHealth>> {
    let settings = settings::load(&state.db).await?;
    let ollama = Ollama::new(&settings.ollama);
    let comfyui = ComfyUi::new(&settings.comfyui);
    let modly = Modly::new(settings.modly.http_url());
    let (ollama, comfyui, modly) = tokio::join!(
        check(ollama.list_models()),
        check(comfyui.system_stats()),
        check(modly.models())
    );
    Ok(Json(ServiceHealth {
        ollama,
        comfyui,
        modly,
    }))
}

async fn check<T>(request: impl Future<Output = anyhow::Result<T>>) -> Reachability {
    match tokio::time::timeout(Duration::from_secs(3), request).await {
        Ok(Ok(_)) => Reachability {
            ok: true,
            error: None,
        },
        Ok(Err(e)) => Reachability {
            ok: false,
            error: Some(format!("{e:#}")),
        },
        Err(_) => Reachability {
            ok: false,
            error: Some("no answer within 3 seconds".into()),
        },
    }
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
