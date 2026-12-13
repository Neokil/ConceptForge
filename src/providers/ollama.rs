//! Ollama client (https://docs.ollama.com/api).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};

use super::{LlmProvider, PromptContext, PromptOutput};
use crate::settings::Connection;

const SYSTEM_PROMPT: &str = "\
You write prompts for a text-to-image model that creates concept art for video games.
Write one detailed, self-contained image prompt in English describing subject, setting, \
composition, style, colors and lighting. Do not refer to previous images or iterations \
in the prompt itself; the image model only sees the prompt text.

When you receive images from a previous iteration together with user feedback:
- Analyse the images. Keep what the selected images do well.
- Avoid what made the images that were not selected fail.
- Address all of the user's feedback.
- List the changes you made compared to the previous prompt in `changes_made`.

Answer only with the requested JSON.";

pub struct Ollama {
    client: reqwest::Client,
    base: String,
}

impl Ollama {
    pub fn new(connection: &Connection) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15 * 60))
            .build()
            .expect("building HTTP client");
        Self {
            client,
            base: connection.http_url(),
        }
    }

    /// Names of the models currently loaded (`GET /api/ps`).
    pub async fn loaded_models(&self) -> Result<Vec<String>> {
        self.model_names("/api/ps").await
    }

    async fn model_names(&self, path: &str) -> Result<Vec<String>> {
        let response: Value = self
            .client
            .get(format!("{}{path}", self.base))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .context("connecting to Ollama")?
            .error_for_status()?
            .json()
            .await?;
        let mut names: Vec<String> = response["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["name"].as_str().map(String::from))
            .collect();
        names.sort();
        Ok(names)
    }
}

fn output_schema(negative: bool) -> Value {
    let mut properties = json!({
        "positive_prompt": { "type": "string" },
        "changes_made": { "type": "array", "items": { "type": "string" } }
    });
    let mut required = vec!["positive_prompt", "changes_made"];
    if negative {
        properties["negative_prompt"] = json!({ "type": "string" });
        required.push("negative_prompt");
    }
    json!({ "type": "object", "properties": properties, "required": required })
}

fn user_message(ctx: &PromptContext) -> Value {
    let mut text = format!("Title: {}\nDescription: {}\n", ctx.title, ctx.description);
    let mut images = Vec::new();
    if let Some(prev) = &ctx.previous {
        text.push_str(&format!("\nPrevious prompt:\n{}\n", prev.positive_prompt));
        if let Some(negative) = &prev.negative_prompt {
            text.push_str(&format!("\nPrevious negative prompt:\n{negative}\n"));
        }
        if !prev.images.is_empty() {
            text.push_str(
                "\nThe attached images were generated from the previous prompt, in this order:\n",
            );
            for (i, (bytes, selected)) in prev.images.iter().enumerate() {
                let state = if *selected {
                    "selected by the user"
                } else {
                    "not selected"
                };
                text.push_str(&format!("- Image {}: {state}\n", i + 1));
                images.push(base64::engine::general_purpose::STANDARD.encode(bytes));
            }
        }
        match prev.feedback.as_deref().map(str::trim) {
            Some(feedback) if !feedback.is_empty() => {
                text.push_str(&format!("\nUser feedback:\n{feedback}\n"))
            }
            _ => text.push_str("\nThe user gave no written feedback.\n"),
        }
        text.push_str("\nWrite a refined prompt.");
    } else {
        text.push_str("\nWrite the first prompt for this concept. `changes_made` stays empty.");
    }
    if !ctx.negative_prompt_supported {
        text.push_str(
            " Put everything to avoid into the positive prompt as there is no negative prompt.",
        );
    }
    json!({ "role": "user", "content": text, "images": images })
}

impl LlmProvider for Ollama {
    async fn list_models(&self) -> Result<Vec<String>> {
        self.model_names("/api/tags").await
    }

    async fn generate_prompt(&self, model: &str, ctx: &PromptContext) -> Result<PromptOutput> {
        let body = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": SYSTEM_PROMPT },
                user_message(ctx),
            ],
            "format": output_schema(ctx.negative_prompt_supported),
            "stream": false,
            "keep_alive": 0,
        });
        let response = self
            .client
            .post(format!("{}/api/chat", self.base))
            .json(&body)
            .send()
            .await
            .context("connecting to Ollama")?;
        let status = response.status();
        let response: Value = response.json().await.context("reading Ollama response")?;
        if !status.is_success() {
            bail!(
                "Ollama returned {status}: {}",
                response["error"].as_str().unwrap_or("unknown error")
            );
        }
        let content = response["message"]["content"]
            .as_str()
            .context("Ollama response has no content")?;
        let mut output: PromptOutput = serde_json::from_str(content)
            .with_context(|| format!("LLM did not return valid JSON: {content}"))?;
        if output.positive_prompt.trim().is_empty() {
            bail!("LLM returned an empty prompt");
        }
        if !ctx.negative_prompt_supported {
            output.negative_prompt = None;
        }
        Ok(output)
    }
}
