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
}

pub async fn outputs<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    iteration_id: i64,
) -> sqlx::Result<Vec<CharacterOutput>> {
    sqlx::query_as(
        "SELECT a.* FROM character_outputs a JOIN jobs j ON j.id=a.job_id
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
