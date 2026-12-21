//! Database access: connection setup and row types.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use ts_rs::TS;

pub async fn connect(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal);
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .with_context(|| format!("opening database {}", path.display()))?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .context("running migrations")?;
    Ok(pool)
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum EntryStatus {
    Pending,
    Generating,
    Review,
    ImagesAccepted,
    ModelReview,
    Failed,
    Accepted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum IterationStatus {
    Generating,
    Review,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ImageStatus {
    Pending,
    Submitted,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum JobStep {
    Prompt,
    Images,
    Finalize,
    Models,
    Character,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Concept {
    pub id: i64,
    pub name: String,
    pub folder_name: String,
    pub source_filename: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Entry {
    pub id: i64,
    pub concept_id: i64,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub status: EntryStatus,
    pub folder_name: String,
    #[serde(skip)]
    #[ts(skip)]
    pub overrides: String,
    pub created_at: String,
    pub updated_at: String,
    pub model_quality: crate::model_quality::ModelQuality,
    pub entry_type: crate::character::EntryType,
    pub character_model_mode: crate::character::CharacterModelMode,
    #[sqlx(json)]
    pub animations: Vec<crate::character::RequiredAnimation>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Iteration {
    pub id: i64,
    pub entry_id: i64,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub positive_prompt: Option<String>,
    pub negative_prompt: Option<String>,
    pub changes_made: String,
    pub review_feedback: Option<String>,
    pub configuration: String,
    pub status: IterationStatus,
    pub error: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub saved_input: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Image {
    pub id: i64,
    pub iteration_id: i64,
    pub variant: i64,
    pub filename: Option<String>,
    #[ts(type = "number")]
    pub seed: i64,
    #[serde(skip)]
    #[ts(skip)]
    pub comfyui_prompt_id: Option<String>,
    pub status: ImageStatus,
    pub selected: bool,
    pub model_review_feedback: Option<String>,
    pub models_discarded: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct ModelRevision {
    pub id: i64,
    pub image_id: i64,
    pub number: i64,
    pub filename: Option<String>,
    pub approved: bool,
    pub review_selected: bool,
    pub feedback: Option<String>,
    pub reference_filename: Option<String>,
    pub modly_model: Option<String>,
    pub model_quality: Option<crate::model_quality::ModelQuality>,
    pub created_at: String,
    #[serde(skip)]
    #[ts(skip)]
    pub based_on: Option<i64>,
    #[serde(skip)]
    #[ts(skip)]
    pub reference_prompt: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub reference_negative_prompt: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub comfyui_prompt_id: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub modly_run_id: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub modly_base_url: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub game_mesh_path: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub texture_run_id: Option<String>,
    #[sqlx(default)]
    pub idle: bool,
}

pub async fn models_of(db: &SqlitePool, iteration_id: i64) -> sqlx::Result<Vec<ModelRevision>> {
    sqlx::query_as(
        "SELECT m.*, EXISTS(SELECT 1 FROM jobs WHERE idle_model_id = m.id) AS idle
         FROM model_revisions m JOIN images i ON i.id = m.image_id
         WHERE i.iteration_id = ? ORDER BY m.number DESC",
    )
    .bind(iteration_id)
    .fetch_all(db)
    .await
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Job {
    pub id: i64,
    pub iteration_id: i64,
    pub status: JobStatus,
    pub step: JobStep,
    pub progress: f64,
    pub error: Option<String>,
    pub attempts: i64,
    pub created_at: String,
    pub updated_at: String,
    pub idle_model_id: Option<i64>,
}

pub async fn idle_models_active<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    entry_id: i64,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs j JOIN iterations i ON i.id = j.iteration_id
                       WHERE i.entry_id = ? AND j.idle_model_id IS NOT NULL AND j.status IN ('queued', 'running'))",
    )
    .bind(entry_id)
    .fetch_one(db)
    .await
}

pub async fn concept(db: &SqlitePool, id: i64) -> sqlx::Result<Option<Concept>> {
    sqlx::query_as("SELECT * FROM concepts WHERE id = ?")
        .bind(id)
        .fetch_optional(db)
        .await
}

pub async fn entry(db: &SqlitePool, id: i64) -> sqlx::Result<Option<Entry>> {
    sqlx::query_as("SELECT * FROM entries WHERE id = ?")
        .bind(id)
        .fetch_optional(db)
        .await
}

pub async fn iteration(db: &SqlitePool, id: i64) -> sqlx::Result<Option<Iteration>> {
    sqlx::query_as("SELECT * FROM iterations WHERE id = ?")
        .bind(id)
        .fetch_optional(db)
        .await
}

pub async fn iterations_of(db: &SqlitePool, entry_id: i64) -> sqlx::Result<Vec<Iteration>> {
    sqlx::query_as("SELECT * FROM iterations WHERE entry_id = ? ORDER BY number")
        .bind(entry_id)
        .fetch_all(db)
        .await
}

pub async fn latest_iteration<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    entry_id: i64,
) -> sqlx::Result<Option<Iteration>> {
    sqlx::query_as("SELECT * FROM iterations WHERE entry_id = ? ORDER BY number DESC LIMIT 1")
        .bind(entry_id)
        .fetch_optional(db)
        .await
}

pub async fn images_of<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    iteration_id: i64,
) -> sqlx::Result<Vec<Image>> {
    sqlx::query_as("SELECT * FROM images WHERE iteration_id = ? ORDER BY variant")
        .bind(iteration_id)
        .fetch_all(db)
        .await
}

pub async fn job_of<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    iteration_id: i64,
) -> sqlx::Result<Option<Job>> {
    sqlx::query_as("SELECT * FROM jobs WHERE iteration_id = ? ORDER BY id DESC LIMIT 1")
        .bind(iteration_id)
        .fetch_optional(db)
        .await
}

pub async fn set_entry_status(db: &SqlitePool, id: i64, status: EntryStatus) -> sqlx::Result<()> {
    sqlx::query("UPDATE entries SET status = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(now())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}
