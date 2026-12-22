//! HTTP API (docs/product.md §8.4).

mod characters;
mod concepts;
mod entries;
mod events;
mod models;
mod settings;
mod textures;

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde_json::json;

use crate::AppState;

pub type AppStateRef = Arc<AppState>;
pub type ApiResult<T> = Result<T, ApiError>;

pub fn router(state: AppStateRef) -> Router {
    Router::new()
        .route("/api/settings", get(settings::get).put(settings::put))
        .route(
            "/api/settings/idle-model-variants",
            put(settings::set_idle_model_variants),
        )
        .route("/api/settings/test", post(settings::test))
        .route("/api/status", get(settings::status))
        .route("/api/providers/ollama/models", get(settings::ollama_models))
        .route("/api/workflows", get(settings::workflows))
        .route("/api/concepts", get(concepts::list).post(concepts::import))
        .route(
            "/api/concepts/{id}",
            get(concepts::details)
                .patch(concepts::update)
                .delete(concepts::delete),
        )
        .route("/api/concepts/{id}/generate", post(concepts::generate))
        .route(
            "/api/entries/{id}",
            get(entries::details)
                .patch(entries::update)
                .delete(entries::delete),
        )
        .route("/api/entries/{id}/generate", post(entries::generate))
        .route(
            "/api/entries/{id}/character-model-mode",
            put(entries::set_character_model_mode),
        )
        .route("/api/entries/{id}/character", post(characters::generate))
        .route("/api/character-outputs/{id}", get(characters::asset))
        .route(
            "/api/texture-improver/{kind}/{id}/refine",
            post(textures::refine).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/texture-improver/{kind}/{id}/upscale",
            post(textures::upscale).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/api/texture-improver/models", get(textures::list))
        .route(
            "/api/texture-improver/{kind}/{id}/revert",
            post(textures::revert),
        )
        .route(
            "/api/texture-improver/{kind}/{id}/texture",
            put(textures::apply).layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            "/api/character-outputs/{id}/discard",
            post(characters::discard),
        )
        .route(
            "/api/character-outputs/{id}/approve",
            post(characters::approve),
        )
        .route(
            "/api/entries/{id}/model-quality",
            put(entries::set_model_quality),
        )
        .route("/api/entries/{id}/accept", post(entries::accept))
        .route("/api/entries/{id}/reopen", post(entries::reopen))
        .route(
            "/api/entries/{id}/reopen-models",
            post(entries::reopen_models),
        )
        .route("/api/entries/{id}/open-folder", post(entries::open_folder))
        .route("/api/iterations/{id}/review", put(entries::review))
        .route("/api/jobs/retry-failed", post(entries::retry_failed_jobs))
        .route("/api/jobs/{id}/retry", post(entries::retry_job))
        .route("/api/jobs/{id}/cancel", post(entries::cancel_job))
        .route("/api/images/{id}", get(entries::image))
        .route("/api/images/{id}/model", get(entries::model))
        .route("/api/images/{id}/model-review", put(models::save_review))
        .route("/api/images/{id}/discard-models", post(models::discard))
        .route(
            "/api/images/{id}/approve-models",
            post(models::approve_many),
        )
        .route("/api/models/{id}", get(models::preview))
        .route("/api/models/{id}/reference", get(models::reference))
        .route("/api/models/{id}/regenerate", post(models::regenerate))
        .route("/api/models/{id}/approve", post(models::approve))
        .route("/api/events", get(events::stream))
        .with_state(state)
}

/// An error returned to the frontend as `{"error": "..."}`.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    pub fn not_found(what: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: format!("{what} not found"),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(error: E) -> Self {
        let error = error.into();
        Self {
            status: StatusCode::BAD_REQUEST,
            message: format!("{error:#}"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}
