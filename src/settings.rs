//! Application settings, generation configuration and per-entry overrides.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::SqlitePool;
use ts_rs::TS;

const SETTINGS_KEY: &str = "settings";

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Settings {
    pub ollama: Connection,
    pub comfyui: Connection,
    #[serde(default = "default_modly")]
    pub modly: Connection,
    #[serde(default = "default_modly_model")]
    pub modly_model: String,
    #[serde(default = "enabled_by_default")]
    pub modly_game_assets: bool,
    #[serde(default = "enabled_by_default")]
    pub exclude_ground: bool,
    #[serde(default)]
    pub idle_model_variants: bool,
    pub defaults: GenerationConfig,
    pub output_directory: Option<String>,
}

/// Defaults for everything not saved in the settings yet. System-specific values
/// come from `CONCEPTFORGE_*` environment variables, which may be set in a `.env` file.
static DEFAULTS: OnceLock<Settings> = OnceLock::new();

const DEFAULT_PROMPT_LLM: &str = "qwen3-vl:4b-instruct";
const DEFAULT_WORKFLOW: &str = "flux-klein/standard";
const DEFAULT_MODLY_MODEL: &str = "hunyuan3d-21-lowvram/generate";

fn default_modly() -> Connection {
    defaults().modly.clone()
}

fn default_modly_model() -> String {
    defaults().modly_model.clone()
}

fn enabled_by_default() -> bool {
    true
}

pub fn defaults_from_env() -> Result<Settings> {
    let text = |name: &str, fallback: &str| {
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    let port = |name: &str, fallback: u16| -> Result<u16> {
        let value = text(name, &fallback.to_string());
        value
            .parse()
            .with_context(|| format!("{name}={value:?} is not a valid port"))
    };
    let home = directories::UserDirs::new().map(|d| d.home_dir().to_path_buf());
    let output = text("CONCEPTFORGE_OUTPUT_DIR", "~/ConceptForge");
    let output = match (output.strip_prefix("~/"), &home) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().to_string(),
        _ => output,
    };
    Ok(Settings {
        ollama: Connection {
            host: text("CONCEPTFORGE_OLLAMA_HOST", "localhost"),
            port: port("CONCEPTFORGE_OLLAMA_PORT", 11434)?,
        },
        comfyui: Connection {
            host: text("CONCEPTFORGE_COMFYUI_HOST", "localhost"),
            port: port("CONCEPTFORGE_COMFYUI_PORT", 8188)?,
        },
        modly: Connection {
            host: text(
                "CONCEPTFORGE_MODLY_HOST",
                &text("CONCEPTFORGE_COMFYUI_HOST", "localhost"),
            ),
            port: port("CONCEPTFORGE_MODLY_PORT", 8766)?,
        },
        modly_model: text("CONCEPTFORGE_MODLY_MODEL", DEFAULT_MODLY_MODEL),
        modly_game_assets: enabled_by_default(),
        exclude_ground: enabled_by_default(),
        idle_model_variants: false,
        defaults: GenerationConfig {
            prompt_llm: Some(text("CONCEPTFORGE_PROMPT_LLM", DEFAULT_PROMPT_LLM)),
            workflow: Some(text("CONCEPTFORGE_WORKFLOW", DEFAULT_WORKFLOW)),
            ..GenerationConfig::default()
        },
        output_directory: Some(output),
    })
}

/// Sets the defaults; called once at startup after reading the environment.
pub fn set_defaults(defaults: Settings) {
    let _ = DEFAULTS.set(defaults);
}

pub fn defaults() -> &'static Settings {
    DEFAULTS
        .get_or_init(|| defaults_from_env().expect("invalid CONCEPTFORGE_* environment variables"))
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Connection {
    pub host: String,
    pub port: u16,
}

impl Connection {
    pub fn http_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }
}

/// Generation settings. `None` for width/height/steps/guidance and missing
/// model keys mean "use the value stored in the workflow file".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GenerationConfig {
    pub prompt_llm: Option<String>,
    pub workflow: Option<String>,
    #[serde(default)]
    pub models: BTreeMap<String, String>,
    pub variants: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub guidance: Option<f64>,
    pub seed: SeedMode,
}

impl Default for GenerationConfig {
    fn default() -> Self {
        Self {
            prompt_llm: None,
            workflow: None,
            models: BTreeMap::new(),
            variants: 4,
            width: None,
            height: None,
            steps: None,
            guidance: None,
            seed: SeedMode::Random,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[ts(export)]
pub enum SeedMode {
    Random,
    Fixed {
        #[ts(type = "number")]
        value: i64,
    },
}

impl Settings {
    pub fn output_dir(&self) -> Result<PathBuf> {
        match &self.output_directory {
            Some(dir) if !dir.trim().is_empty() => Ok(PathBuf::from(dir)),
            _ => bail!("no output directory configured (Settings → Storage)"),
        }
    }
}

pub async fn load(db: &SqlitePool) -> Result<Settings> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(SETTINGS_KEY)
        .fetch_optional(db)
        .await?;
    Ok(match row {
        Some((json,)) => serde_json::from_str::<Settings>(&json)?,
        None => defaults().clone(),
    }
    .with_missing_defaults())
}

impl Settings {
    /// Fills values that are not set with the defaults, so the app works without setup.
    fn with_missing_defaults(mut self) -> Self {
        let defaults = defaults();
        let blank = |v: &Option<String>| v.as_deref().is_none_or(|v| v.trim().is_empty());
        if blank(&self.output_directory) {
            self.output_directory = defaults.output_directory.clone();
        }
        if blank(&self.defaults.prompt_llm) {
            self.defaults.prompt_llm = defaults.defaults.prompt_llm.clone();
        }
        if blank(&self.defaults.workflow) {
            self.defaults.workflow = defaults.defaults.workflow.clone();
        }
        self
    }
}

pub async fn save(db: &SqlitePool, settings: &Settings) -> Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(SETTINGS_KEY)
        .bind(serde_json::to_string(settings)?)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn set_idle_model_variants(db: &SqlitePool, enabled: bool) -> Result<()> {
    let mut initial = defaults().clone();
    initial.idle_model_variants = enabled;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?, ?)
         ON CONFLICT(key) DO UPDATE SET value = json_set(settings.value, '$.idle_model_variants', json(?))",
    )
    .bind(SETTINGS_KEY)
    .bind(serde_json::to_string(&initial)?)
    .bind(if enabled { "true" } else { "false" })
    .execute(db)
    .await?;
    Ok(())
}

pub fn validate(settings: &Settings) -> Result<()> {
    if settings.modly.host.trim().is_empty()
        || settings.modly.port == 0
        || settings.modly_model.trim().is_empty()
    {
        bail!("Modly requires a host, port and image-to-3D model ID");
    }
    if settings.defaults.variants == 0 {
        bail!("variants must be at least 1");
    }
    if let Some(dir) = &settings.output_directory
        && !dir.trim().is_empty()
    {
        validate_output_dir(Path::new(dir))?;
    }
    Ok(())
}

/// The output directory must exist and be writable.
pub fn validate_output_dir(dir: &Path) -> Result<()> {
    if !dir.is_absolute() {
        bail!("output directory must be an absolute path");
    }
    if !dir.is_dir() {
        bail!("output directory {} does not exist", dir.display());
    }
    let probe = dir.join(format!(".conceptforge-write-test-{}", uuid::Uuid::new_v4()));
    std::fs::write(&probe, b"")
        .map_err(|e| anyhow::anyhow!("output directory {} is not writable: {e}", dir.display()))?;
    let _ = std::fs::remove_file(probe);
    Ok(())
}

/// Applies per-entry overrides (a partial `GenerationConfig` as JSON) to the defaults.
pub fn apply_overrides(defaults: &GenerationConfig, overrides: &Value) -> Result<GenerationConfig> {
    let mut base = serde_json::to_value(defaults)?;
    let (Some(base_obj), Some(over_obj)) = (base.as_object_mut(), overrides.as_object()) else {
        return Ok(defaults.clone());
    };
    for (key, value) in over_obj {
        if key == "models" {
            let models = base_obj
                .entry("models")
                .or_insert_with(|| Value::Object(Map::new()));
            if let (Some(models), Some(over_models)) = (models.as_object_mut(), value.as_object()) {
                for (k, v) in over_models {
                    models.insert(k.clone(), v.clone());
                }
            }
        } else {
            base_obj.insert(key.clone(), value.clone());
        }
    }
    Ok(serde_json::from_value(base)?)
}

/// Removes override values that equal the defaults, so only real differences are stored.
/// Also validates that the overrides form a valid configuration.
pub fn normalize_overrides(defaults: &GenerationConfig, overrides: &Value) -> Result<Value> {
    let Some(over_obj) = overrides.as_object() else {
        bail!("overrides must be a JSON object");
    };
    apply_overrides(defaults, overrides)?;
    let base = serde_json::to_value(defaults)?;
    let mut result = Map::new();
    for (key, value) in over_obj {
        if key == "models" {
            let mut models = Map::new();
            for (k, v) in value.as_object().into_iter().flatten() {
                if base["models"].get(k) != Some(v) {
                    models.insert(k.clone(), v.clone());
                }
            }
            if !models.is_empty() {
                result.insert(key.clone(), Value::Object(models));
            }
        } else if base.get(key) != Some(value) {
            result.insert(key.clone(), value.clone());
        }
    }
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn overrides_merge_and_normalize() {
        let mut defaults = GenerationConfig::default();
        defaults.models.insert("vae".into(), "a.safetensors".into());
        let overrides = json!({"variants": 2, "models": {"unet": "b"}, "seed": {"mode": "random"}});
        let merged = apply_overrides(&defaults, &overrides).unwrap();
        assert_eq!(merged.variants, 2);
        assert_eq!(merged.models["vae"], "a.safetensors");
        assert_eq!(merged.models["unet"], "b");
        let normalized = normalize_overrides(&defaults, &overrides).unwrap();
        assert_eq!(normalized, json!({"variants": 2, "models": {"unet": "b"}}));
    }
}
