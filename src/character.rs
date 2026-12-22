use std::collections::HashSet;

use crate::db::{Entry, EntryStatus};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum EntryType {
    Object,
    Character,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CharacterModelMode {
    SingleImage,
    MultiImage,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RequiredAnimation {
    pub name: String,
    pub prompt: String,
}

pub fn validate_animations(animations: &mut [RequiredAnimation]) -> anyhow::Result<()> {
    let mut names = HashSet::new();
    for animation in animations {
        animation.name = animation.name.trim().to_owned();
        animation.prompt = animation.prompt.trim().to_owned();
        anyhow::ensure!(
            !animation.name.is_empty() && !animation.prompt.is_empty(),
            "each animation needs a name and a prompt"
        );
        anyhow::ensure!(
            names.insert(animation.name.to_lowercase()),
            "duplicate animation name: {}",
            animation.name
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CharacterOutputKind {
    View,
    Rig,
    Animation,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CharacterAngle {
    Right,
    Back,
    Left,
}

impl CharacterAngle {
    pub fn from_name(name: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_value(serde_json::Value::String(
            name.into(),
        ))?)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Back => "back",
            Self::Left => "left",
        }
    }

    pub fn camera(self) -> &'static str {
        match self {
            Self::Right => "exact right profile, showing the character's own right side",
            Self::Back => "straight-on rear view, showing the back of the head and both heels",
            Self::Left => "exact left profile, showing the character's own left side",
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct CharacterOutput {
    pub id: i64,
    pub kind: CharacterOutputKind,
    pub name: String,
    pub prompt: Option<String>,
    pub mode: Option<CharacterModelMode>,
    pub rig_id: Option<i64>,
    pub filename: Option<String>,
    pub approved: bool,
    #[serde(skip)]
    pub run_key: String,
    #[serde(skip)]
    pub remote_id: Option<String>,
    #[serde(skip)]
    pub mesh_path: Option<String>,
    #[serde(skip)]
    pub modly_url: Option<String>,
    #[sqlx(default)]
    pub job_status: Option<crate::db::JobStatus>,
    #[sqlx(default)]
    pub job_error: Option<String>,
}

pub async fn outputs<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    iteration_id: i64,
) -> sqlx::Result<Vec<CharacterOutput>> {
    sqlx::query_as(
        "SELECT a.*, j.status AS job_status, j.error AS job_error FROM character_outputs a JOIN jobs j ON j.id=a.job_id
         WHERE j.iteration_id=? ORDER BY a.id DESC",
    )
    .bind(iteration_id)
    .fetch_all(db)
    .await
}

pub fn review_status(entry: &Entry, outputs: &[CharacterOutput]) -> EntryStatus {
    let rig = outputs
        .iter()
        .find(|output| output.kind == CharacterOutputKind::Rig && output.approved);
    if rig.is_some_and(|rig| {
        entry.animations.iter().all(|required| {
            outputs.iter().any(|output| {
                output.approved
                    && output.kind == CharacterOutputKind::Animation
                    && output.rig_id == Some(rig.id)
                    && output.name == required.name
                    && output.prompt.as_deref() == Some(required.prompt.as_str())
            })
        })
    }) {
        EntryStatus::Accepted
    } else {
        EntryStatus::ImagesAccepted
    }
}

pub struct NewOutput<'a> {
    pub kind: CharacterOutputKind,
    pub name: &'a str,
    pub prompt: Option<&'a str>,
    pub mode: Option<CharacterModelMode>,
    pub rig_id: Option<i64>,
}

pub async fn enqueue(
    tx: &mut sqlx::SqliteConnection,
    entry_id: i64,
    iteration_id: i64,
    output: NewOutput<'_>,
) -> sqlx::Result<()> {
    let now = crate::db::now();
    let job_id: i64 = sqlx::query_scalar(
        "INSERT INTO jobs (iteration_id,status,step,created_at,updated_at)
         VALUES (?,'queued','character',?,?) RETURNING id",
    )
    .bind(iteration_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO character_outputs (job_id,kind,name,prompt,mode,rig_id,run_key)
         VALUES (?,?,?,?,?,?,?)",
    )
    .bind(job_id)
    .bind(output.kind)
    .bind(output.name)
    .bind(output.prompt)
    .bind(output.mode)
    .bind(output.rig_id)
    .bind(uuid::Uuid::new_v4().simple().to_string())
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE entries SET status='generating',updated_at=? WHERE id=?")
        .bind(&now)
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Queues every required clip that has no attempt yet, so all of them can be reviewed together.
pub async fn enqueue_missing_animations(
    tx: &mut sqlx::SqliteConnection,
    entry: &Entry,
    iteration_id: i64,
    outputs: &[CharacterOutput],
) -> sqlx::Result<bool> {
    let Some(rig) = outputs
        .iter()
        .find(|output| output.kind == CharacterOutputKind::Rig && output.approved)
    else {
        return Ok(false);
    };
    let mut queued = false;
    for clip in entry.animations.iter().filter(|clip| {
        !outputs.iter().any(|output| {
            output.kind == CharacterOutputKind::Animation
                && output.rig_id == Some(rig.id)
                && output.name == clip.name
                && output.prompt.as_deref() == Some(clip.prompt.as_str())
        })
    }) {
        enqueue(
            tx,
            entry.id,
            iteration_id,
            NewOutput {
                kind: CharacterOutputKind::Animation,
                name: &clip.name,
                prompt: Some(&clip.prompt),
                mode: None,
                rig_id: Some(rig.id),
            },
        )
        .await?;
        queued = true;
    }
    Ok(queued)
}

/// Entry status after a character job ends: still generating while other jobs wait.
pub async fn settled_status(
    tx: &mut sqlx::SqliteConnection,
    entry: &Entry,
    iteration_id: i64,
    ended_job: i64,
) -> sqlx::Result<EntryStatus> {
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE iteration_id = ? AND id != ? AND step = 'character'
                       AND status IN ('queued', 'running'))",
    )
    .bind(iteration_id)
    .bind(ended_job)
    .fetch_one(&mut *tx)
    .await?;
    if pending {
        return Ok(EntryStatus::Generating);
    }
    let outputs = outputs(&mut *tx, iteration_id).await?;
    Ok(review_status(entry, &outputs))
}

/// Clips whose latest attempt for the approved rig failed (cancelled attempts are left alone).
pub async fn failed_clips(
    db: &sqlx::SqlitePool,
    concept_id: Option<i64>,
) -> sqlx::Result<Vec<(i64, i64, i64, String, String)>> {
    sqlx::query_as(
        "SELECT e.id, i.id, a.rig_id, a.name, COALESCE(a.prompt, '')
         FROM character_outputs a JOIN jobs j ON j.id = a.job_id
         JOIN iterations i ON i.id = j.iteration_id JOIN entries e ON e.id = i.entry_id
         WHERE a.kind = 'animation' AND j.status = 'failed' AND (?1 IS NULL OR e.concept_id = ?1)
           AND i.number = (SELECT MAX(number) FROM iterations WHERE entry_id = e.id)
           AND a.id = (SELECT MAX(b.id) FROM character_outputs b JOIN jobs k ON k.id = b.job_id
                       WHERE k.iteration_id = i.id AND b.kind = 'animation'
                         AND b.rig_id IS a.rig_id AND b.name = a.name AND b.prompt IS a.prompt)
           AND EXISTS (SELECT 1 FROM character_outputs r WHERE r.id = a.rig_id AND r.approved)
         ORDER BY e.concept_id, e.number, a.id",
    )
    .bind(concept_id)
    .fetch_all(db)
    .await
}
