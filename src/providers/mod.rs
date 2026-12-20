//! AI providers. The rest of the application only uses these traits.

pub mod comfyui;
pub mod modly;
pub mod ollama;

use std::collections::BTreeMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::workflow::Workflow;

/// Everything the LLM needs to write the prompt for one iteration.
pub struct PromptContext {
    pub title: String,
    pub description: String,
    pub previous: Option<PreviousIteration>,
    pub negative_prompt_supported: bool,
    pub exclude_ground: bool,
    pub character_front: bool,
}

pub struct PreviousIteration {
    pub positive_prompt: String,
    pub negative_prompt: Option<String>,
    /// Image bytes and whether the user selected the image.
    pub images: Vec<(Vec<u8>, bool)>,
    pub feedback: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptOutput {
    pub positive_prompt: String,
    #[serde(default)]
    pub negative_prompt: Option<String>,
    #[serde(default)]
    pub changes_made: Vec<String>,
}

pub struct GeneratedImage {
    pub bytes: Vec<u8>,
}

/// Outcome of waiting for a submitted image generation.
pub enum WaitResult {
    Done(GeneratedImage),
    /// ComfyUI does not know the prompt (e.g. it was restarted); submit again.
    Lost,
}

#[allow(async_fn_in_trait)]
pub trait LlmProvider {
    async fn list_models(&self) -> Result<Vec<String>>;
    async fn generate_prompt(&self, model: &str, ctx: &PromptContext) -> Result<PromptOutput>;
}

#[allow(async_fn_in_trait)]
pub trait ImageProvider {
    /// Model key of the workflow → available options.
    async fn model_options(&self, workflow: &Workflow) -> Result<BTreeMap<String, Vec<String>>>;
    /// Submits a workflow graph and returns its prompt id.
    async fn submit(&self, graph: &serde_json::Value) -> Result<String>;
    /// Waits for a submitted prompt. `progress` receives values between 0 and 1.
    async fn wait(
        &self,
        prompt_id: &str,
        progress: &mut (dyn FnMut(f64) + Send),
    ) -> Result<WaitResult>;
    /// Removes a submitted prompt from the queue or interrupts it if it is running.
    async fn cancel(&self, prompt_id: &str) -> Result<()>;
    async fn free_memory(&self) -> Result<()>;
}
