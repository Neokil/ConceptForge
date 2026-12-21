//! ComfyUI workflow templates and their node-input mappings (see docs/product.md §3.3).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

#[derive(Debug, Clone, Deserialize)]
pub struct NodeInput {
    pub node: String,
    pub input: String,
}

/// One node input or a list of node inputs that all receive the same value.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "OneOrMany")]
pub struct Targets(pub Vec<NodeInput>);

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(NodeInput),
    Many(Vec<NodeInput>),
}

impl From<OneOrMany> for Targets {
    fn from(value: OneOrMany) -> Self {
        match value {
            OneOrMany::One(ni) => Targets(vec![ni]),
            OneOrMany::Many(list) => Targets(list),
        }
    }
}

impl Targets {
    pub fn first(&self) -> Option<&NodeInput> {
        self.0.first()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mapping {
    pub positive_prompt: Targets,
    pub negative_prompt: Option<Targets>,
    pub seed: Option<Targets>,
    pub width: Option<Targets>,
    pub height: Option<Targets>,
    pub steps: Option<Targets>,
    pub guidance: Option<Targets>,
    #[serde(default)]
    pub models: BTreeMap<String, Targets>,
}

#[derive(Debug, Clone)]
pub struct Workflow {
    pub id: String,
    pub graph: Value,
    pub mapping: Mapping,
}

/// Which settings a workflow supports and the values stored in the workflow file.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct WorkflowInfo {
    pub id: String,
    pub negative_prompt: bool,
    pub seed: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub guidance: Option<f64>,
    pub supports_width: bool,
    pub supports_height: bool,
    pub supports_steps: bool,
    pub supports_guidance: bool,
    /// Model key → value in the workflow file.
    pub models: BTreeMap<String, String>,
}

/// Concrete values for one ComfyUI submission.
#[derive(Debug, Clone)]
pub struct GenerationParams {
    pub positive_prompt: String,
    pub negative_prompt: Option<String>,
    pub seed: i64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub guidance: Option<f64>,
    pub models: BTreeMap<String, String>,
}

pub fn character_angle(reference: &str, params: &GenerationParams) -> Result<Value> {
    let standard = Workflow {
        id: "flux-klein/standard".into(),
        graph: serde_json::from_str(include_str!("../workflows/flux-klein/standard.json"))?,
        mapping: serde_json::from_str(include_str!(
            "../workflows/flux-klein/standard.mapping.json"
        ))?,
    };
    let mut graph = standard.build(params)?;
    graph["10"] = serde_json::json!({"class_type":"LoadImage","inputs":{"image":reference}});
    graph["11"] =
        serde_json::json!({"class_type":"VAEEncode","inputs":{"pixels":["10",0],"vae":["3",0]}});
    graph["12"] = serde_json::json!({"class_type":"ReferenceLatent","inputs":{"conditioning":["4",0],"latent":["11",0]}});
    graph["7"]["inputs"]["positive"] = serde_json::json!(["12", 0]);
    Ok(graph)
}

pub fn texture_patch(reference: &str, mask: &str, prompt: String, seed: i64) -> Result<Value> {
    let mut graph = character_angle(
        reference,
        &GenerationParams {
            positive_prompt: prompt,
            negative_prompt: None,
            seed,
            width: None,
            height: None,
            steps: None,
            guidance: None,
            models: Default::default(),
        },
    )?;
    graph["13"] = serde_json::json!({"class_type":"LoadImage","inputs":{"image":mask}});
    graph["14"] =
        serde_json::json!({"class_type":"ImageToMask","inputs":{"image":["13",0],"channel":"red"}});
    graph["15"] = serde_json::json!({"class_type":"SetLatentNoiseMask","inputs":{"samples":["11",0],"mask":["14",0]}});
    graph["7"]["inputs"]["latent_image"] = serde_json::json!(["15", 0]);
    graph["7"]["inputs"]["denoise"] = serde_json::json!(0.58);
    Ok(graph)
}

pub fn texture_upscale(image: &str, width: u32, height: u32, strength: f64) -> Value {
    use serde_json::json;
    json!({
        "1": {"class_type":"LoadImage","inputs":{"image":image}},
        "2": {"class_type":"UpscaleModelLoader","inputs":{"model_name":"4x-UltraSharp.safetensors"}},
        "3": {"class_type":"ImageUpscaleWithModel","inputs":{"upscale_model":["2",0],"image":["1",0]}},
        "4": {"class_type":"ImageScale","inputs":{"image":["3",0],"upscale_method":"lanczos","width":width,"height":height,"crop":"disabled"}},
        "5": {"class_type":"ImageScale","inputs":{"image":["1",0],"upscale_method":"lanczos","width":width,"height":height,"crop":"disabled"}},
        "6": {"class_type":"ImageBlend","inputs":{"image1":["5",0],"image2":["4",0],"blend_factor":strength,"blend_mode":"normal"}},
        "7": {"class_type":"PreviewImage","inputs":{"images":["6",0]}}
    })
}
pub fn list(dir: &Path) -> Result<Vec<Workflow>> {
    let mut result = Vec::new();
    let Ok(folders) = std::fs::read_dir(dir) else {
        return Ok(result);
    };
    for folder in folders.flatten() {
        if !folder.path().is_dir() {
            continue;
        }
        let folder_name = folder.file_name().to_string_lossy().to_string();
        for file in std::fs::read_dir(folder.path())?.flatten() {
            let name = file.file_name().to_string_lossy().to_string();
            if let Some(stem) = name.strip_suffix(".json") {
                if stem.ends_with(".mapping") {
                    continue;
                }
                let id = format!("{folder_name}/{stem}");
                match load(dir, &id) {
                    Ok(workflow) => result.push(workflow),
                    Err(e) => tracing::warn!("skipping workflow {id}: {e:#}"),
                }
            }
        }
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}

pub fn load(dir: &Path, id: &str) -> Result<Workflow> {
    let parts: Vec<&str> = id.split('/').collect();
    let valid = parts.len() == 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && !p.starts_with('.') && !p.contains('\\'));
    if !valid {
        bail!("invalid workflow id {id:?}");
    }
    let base = dir.join(parts[0]);
    let graph_path = base.join(format!("{}.json", parts[1]));
    let mapping_path = base.join(format!("{}.mapping.json", parts[1]));
    let graph: Value = serde_json::from_str(
        &std::fs::read_to_string(&graph_path)
            .with_context(|| format!("reading {}", graph_path.display()))?,
    )
    .with_context(|| format!("parsing {}", graph_path.display()))?;
    let mapping: Mapping = serde_json::from_str(
        &std::fs::read_to_string(&mapping_path)
            .with_context(|| format!("reading {}", mapping_path.display()))?,
    )
    .with_context(|| format!("parsing {}", mapping_path.display()))?;
    let workflow = Workflow {
        id: id.to_string(),
        graph,
        mapping,
    };
    workflow.validate()?;
    Ok(workflow)
}

impl Workflow {
    fn all_targets(&self) -> Vec<&Targets> {
        let m = &self.mapping;
        let mut targets = vec![&m.positive_prompt];
        targets.extend(
            [
                &m.negative_prompt,
                &m.seed,
                &m.width,
                &m.height,
                &m.steps,
                &m.guidance,
            ]
            .into_iter()
            .flatten(),
        );
        targets.extend(m.models.values());
        targets
    }

    fn validate(&self) -> Result<()> {
        for targets in self.all_targets() {
            if targets.0.is_empty() {
                bail!("mapping contains an empty list of node inputs");
            }
        }
        for ni in self.all_targets().into_iter().flat_map(|t| &t.0) {
            if self.get(ni).is_none() {
                bail!(
                    "mapping refers to missing node input {}.{}",
                    ni.node,
                    ni.input
                );
            }
        }
        Ok(())
    }

    fn get(&self, ni: &NodeInput) -> Option<&Value> {
        self.graph.get(&ni.node)?.get("inputs")?.get(&ni.input)
    }

    /// The value in the workflow file (of the first target).
    fn value(&self, targets: &Option<Targets>) -> Option<&Value> {
        targets
            .as_ref()
            .and_then(Targets::first)
            .and_then(|ni| self.get(ni))
    }

    pub fn class_type(&self, node: &str) -> Option<&str> {
        self.graph.get(node)?.get("class_type")?.as_str()
    }

    fn get_u32(&self, targets: &Option<Targets>) -> Option<u32> {
        self.value(targets)
            .and_then(Value::as_u64)
            .map(|v| v as u32)
    }

    /// Node class and input name of a model key, used for model discovery.
    pub fn model_node(&self, key: &str) -> Option<(&str, &str)> {
        let ni = self.mapping.models.get(key)?.first()?;
        Some((self.class_type(&ni.node)?, ni.input.as_str()))
    }

    pub fn info(&self) -> WorkflowInfo {
        let m = &self.mapping;
        WorkflowInfo {
            id: self.id.clone(),
            negative_prompt: m.negative_prompt.is_some(),
            seed: m.seed.is_some(),
            width: self.get_u32(&m.width),
            height: self.get_u32(&m.height),
            steps: self.get_u32(&m.steps),
            guidance: self.value(&m.guidance).and_then(Value::as_f64),
            supports_width: m.width.is_some(),
            supports_height: m.height.is_some(),
            supports_steps: m.steps.is_some(),
            supports_guidance: m.guidance.is_some(),
            models: m
                .models
                .iter()
                .map(|(k, t)| {
                    let value = self.value(&Some(t.clone())).and_then(Value::as_str);
                    (k.clone(), value.unwrap_or_default().to_string())
                })
                .collect(),
        }
    }

    /// Returns the workflow graph with all mapped inputs set.
    pub fn build(&self, params: &GenerationParams) -> Result<Value> {
        let mut graph = self.graph.clone();
        let mut set = |targets: &Targets, value: Value| -> Result<()> {
            for ni in &targets.0 {
                let slot = graph
                    .get_mut(&ni.node)
                    .and_then(|n| n.get_mut("inputs"))
                    .and_then(|i| i.get_mut(&ni.input))
                    .ok_or_else(|| anyhow!("missing node input {}.{}", ni.node, ni.input))?;
                *slot = value.clone();
            }
            Ok(())
        };
        let m = &self.mapping;
        set(&m.positive_prompt, params.positive_prompt.clone().into())?;
        if let Some(ni) = &m.negative_prompt {
            set(
                ni,
                params.negative_prompt.clone().unwrap_or_default().into(),
            )?;
        }
        if let Some(ni) = &m.seed {
            set(ni, params.seed.into())?;
        }
        for (ni, value) in [
            (&m.width, params.width),
            (&m.height, params.height),
            (&m.steps, params.steps),
        ] {
            if let (Some(ni), Some(v)) = (ni, value) {
                set(ni, v.into())?;
            }
        }
        if let (Some(ni), Some(v)) = (&m.guidance, params.guidance) {
            set(ni, v.into())?;
        }
        for (key, ni) in &m.models {
            if let Some(model) = params.models.get(key) {
                set(ni, model.clone().into())?;
            }
        }
        Ok(graph)
    }
}

/// Installs the bundled workflow and updates the legacy stock output node.
pub fn install_bundled(dir: &Path) -> Result<()> {
    let target = dir.join("flux-klein");
    std::fs::create_dir_all(&target)?;
    let path = target.join("standard.json");
    let bundled = include_str!("../workflows/flux-klein/standard.json");
    if path.exists() {
        let legacy = serde_json::json!({
            "class_type": "SaveImage",
            "inputs": { "filename_prefix": "conceptforge", "images": ["8", 0] }
        });
        if let Ok(mut graph) = serde_json::from_slice::<Value>(&std::fs::read(&path)?)
            && graph.get("9") == Some(&legacy)
        {
            let bundled: Value = serde_json::from_str(bundled)?;
            graph["9"] = bundled["9"].clone();
            crate::output::write_atomic(&path, &serde_json::to_vec_pretty(&graph)?)?;
        }
    } else {
        std::fs::write(path, bundled)?;
    }
    let mapping = target.join("standard.mapping.json");
    if !mapping.exists() {
        std::fs::write(
            mapping,
            include_str!("../workflows/flux-klein/standard.mapping.json"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_workflow_is_valid() {
        let dir = std::env::temp_dir().join(format!("cf-wf-{}", uuid::Uuid::new_v4()));
        install_bundled(&dir).unwrap();
        let workflows = list(&dir).unwrap();
        assert_eq!(workflows.len(), 1);
        let wf = &workflows[0];
        let params = GenerationParams {
            positive_prompt: "a castle".into(),
            negative_prompt: None,
            seed: 42,
            width: Some(512),
            height: None,
            steps: None,
            guidance: None,
            models: BTreeMap::new(),
        };
        let graph = wf.build(&params).unwrap();
        assert_eq!(graph["9"]["class_type"], "PreviewImage");
        let m = &wf.mapping;
        let ni = m.positive_prompt.first().unwrap();
        assert_eq!(graph[&ni.node]["inputs"][&ni.input], "a castle");
        for ni in &m.width.as_ref().unwrap().0 {
            assert_eq!(graph[&ni.node]["inputs"][&ni.input], 512);
        }
        let mut legacy = graph;
        legacy["9"] = serde_json::json!({
            "class_type": "SaveImage",
            "inputs": { "filename_prefix": "conceptforge", "images": ["8", 0] }
        });
        std::fs::write(dir.join("flux-klein/standard.json"), legacy.to_string()).unwrap();
        install_bundled(&dir).unwrap();
        let migrated = load(&dir, "flux-klein/standard").unwrap();
        assert_eq!(migrated.graph["9"]["class_type"], "PreviewImage");
        assert_eq!(migrated.graph[&ni.node]["inputs"][&ni.input], "a castle");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
