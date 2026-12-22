mod api;
mod approval;
mod character;
mod character_worker;
mod db;
mod frontend;
mod generation;
mod idle_models;
mod model_quality;
mod output;
mod providers;
mod rig_names;
mod settings;
mod worker;
mod workflow;

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::Parser;
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::{Notify, broadcast};
use ts_rs::TS;

use crate::db::{Job, JobStep};

/// Turns CSV files of game ideas into AI-generated concept art.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Port of the web UI (only reachable from this machine).
    #[arg(long, env = "CONCEPTFORGE_PORT", default_value_t = 8080)]
    port: u16,
    /// Do not open the web UI in the default browser.
    #[arg(long)]
    no_browser: bool,
}

pub struct AppState {
    pub db: SqlitePool,
    pub workflows_dir: PathBuf,
    pub events: broadcast::Sender<Event>,
    /// Wakes the worker when a job was queued.
    pub wake: Notify,
    /// Running jobs the user asked to cancel; the worker stops them.
    pub cancel_requests: Mutex<HashSet<i64>>,
    pub metadata_write: tokio::sync::Mutex<()>,
    pub gpu: tokio::sync::Mutex<()>,
}

/// Pushed to the frontend via Server-Sent Events whenever an entry or its job changes.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Event {
    pub concept_id: i64,
    pub entry_id: i64,
    pub job: Option<Job>,
    /// Only the job progress changed; nothing needs to be reloaded.
    pub progress_only: bool,
}

impl AppState {
    /// Sends the current state of an entry's latest job.
    pub async fn emit(&self, entry_id: i64) {
        let Ok(Some(entry)) = db::entry(&self.db, entry_id).await else {
            return;
        };
        let job = match db::latest_iteration(&self.db, entry_id).await {
            Ok(Some(iteration)) => db::job_of(&self.db, iteration.id).await.ok().flatten(),
            _ => None,
        };
        let _ = self.events.send(Event {
            concept_id: entry.concept_id,
            entry_id,
            job,
            progress_only: false,
        });
    }

    /// Sends a progress update without touching the database.
    pub fn emit_progress(
        &self,
        entry_id: i64,
        concept_id: i64,
        job: &Job,
        step: JobStep,
        progress: f64,
    ) {
        let mut job = job.clone();
        job.status = db::JobStatus::Running;
        job.step = step;
        job.progress = progress;
        let _ = self.events.send(Event {
            concept_id,
            entry_id,
            job: Some(job),
            progress_only: true,
        });
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    // System-specific defaults may come from a .env file; real environment variables win.
    let env_file = dotenvy::dotenv();
    match run(Cli::parse(), env_file).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli, env_file: dotenvy::Result<PathBuf>) -> Result<()> {
    match env_file {
        Ok(path) => tracing::info!("loaded defaults from {}", path.display()),
        Err(e) if e.not_found() => {}
        Err(e) => return Err(e).context("reading .env"),
    }
    settings::set_defaults(settings::defaults_from_env()?);
    let dirs = directories::ProjectDirs::from("", "", "conceptforge")
        .context("cannot determine the user data directory")?;
    let data_dir = dirs.data_dir();
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("creating {}", data_dir.display()))?;
    let workflows_dir = data_dir.join("workflows");
    workflow::install_bundled(&workflows_dir)?;
    let db = db::connect(&data_dir.join("conceptforge.db")).await?;
    let mut tx = db.begin().await?;
    approval::queue_ready_models(&mut tx, None).await?;
    tx.commit().await?;

    // Create the default output directory so the app works without any setup.
    let current = settings::load(&db).await?;
    if current.output_directory == settings::defaults().output_directory
        && let Ok(dir) = current.output_dir()
        && !dir.exists()
    {
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        tracing::info!("created output directory {}", dir.display());
    }

    let (events, _) = broadcast::channel(256);
    let state = Arc::new(AppState {
        db,
        workflows_dir,
        events,
        wake: Notify::new(),
        cancel_requests: Mutex::new(HashSet::new()),
        metadata_write: tokio::sync::Mutex::new(()),
        gpu: tokio::sync::Mutex::new(()),
    });

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, cli.port));
    let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| {
        format!(
            "cannot listen on port {} (is it already in use? try --port)",
            cli.port
        )
    })?;

    tokio::spawn(worker::run(state.clone()));

    let url = format!("http://localhost:{}", cli.port);
    println!("ConceptForge running at {url}");
    if !cli.no_browser
        && let Err(e) = open::that_detached(&url)
    {
        tracing::warn!("could not open the browser: {e}");
    }

    let app = api::router(state).fallback(frontend::serve);
    axum::serve(listener, app).await?;
    Ok(())
}
