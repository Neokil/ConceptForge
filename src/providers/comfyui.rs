//! ComfyUI client (https://docs.comfy.org/development/comfyui-server/comms_routes).

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::{GeneratedImage, ImageProvider, WaitResult};
use crate::settings::Connection;
use crate::workflow::Workflow;

pub struct ComfyUi {
    client: reqwest::Client,
    base: String,
    ws_url: String,
    client_id: String,
}

impl ComfyUi {
    pub fn new(connection: &Connection) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(120))
            .build()
            .expect("building HTTP client");
        let client_id = uuid::Uuid::new_v4().to_string();
        Self {
            client,
            base: connection.http_url(),
            ws_url: format!(
                "ws://{}:{}/ws?clientId={client_id}",
                connection.host, connection.port
            ),
            client_id,
        }
    }

    async fn get_json(&self, path: &str) -> Result<Value> {
        Ok(self
            .client
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .context("connecting to ComfyUI")?
            .error_for_status()?
            .json()
            .await?)
    }

    /// `GET /system_stats`, used for the connection test.
    pub async fn system_stats(&self) -> Result<Value> {
        self.get_json("/system_stats").await
    }

    pub async fn upload_reference(&self, name: String, bytes: Vec<u8>) -> Result<String> {
        let form = reqwest::multipart::Form::new()
            .text("subfolder", "conceptforge")
            .text("overwrite", "true")
            .part(
                "image",
                reqwest::multipart::Part::bytes(bytes).file_name(name),
            );
        let saved: Value = self
            .client
            .post(format!("{}/upload/image", self.base))
            .multipart(form)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let name = saved["name"]
            .as_str()
            .context("ComfyUI returned no reference filename")?;
        Ok(format!("conceptforge/{name}"))
    }

    async fn input_options(&self, class_type: &str, input: &str) -> Result<Vec<String>> {
        let info = self.get_json(&format!("/object_info/{class_type}")).await?;
        let node = &info[class_type]["input"];
        let spec = node["required"]
            .get(input)
            .or_else(|| node["optional"].get(input));
        let Some(spec) = spec else {
            bail!("node {class_type} has no input {input}");
        };
        // Older format: [[options...], {...}]; newer format: ["COMBO", {"options": [...]}].
        let options = match &spec[0] {
            Value::Array(list) => list.clone(),
            Value::String(s) if s == "COMBO" => {
                spec[1]["options"].as_array().cloned().unwrap_or_default()
            }
            _ => Vec::new(),
        };
        Ok(options
            .into_iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect())
    }

    async fn in_queue(&self, prompt_id: &str) -> Result<bool> {
        let queue = self.get_json("/queue").await?;
        let contains = |key: &str| {
            queue[key]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| item.get(1).and_then(Value::as_str) == Some(prompt_id))
        };
        Ok(contains("queue_running") || contains("queue_pending"))
    }

    /// Returns the finished image, or `None` if the prompt has not finished yet.
    async fn finished(&self, prompt_id: &str) -> Result<Option<GeneratedImage>> {
        let history = self.get_json(&format!("/history/{prompt_id}")).await?;
        let Some(entry) = history.get(prompt_id) else {
            return Ok(None);
        };
        let status = &entry["status"];
        if status["status_str"] == "error" {
            let message = status["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m[0] == "execution_error")
                .and_then(|m| m[1]["exception_message"].as_str())
                .unwrap_or("unknown error");
            bail!("ComfyUI execution failed: {}", message.trim());
        }
        if status["completed"] == false {
            return Ok(None);
        }
        let image = entry["outputs"]
            .as_object()
            .into_iter()
            .flat_map(|outputs| outputs.values())
            .flat_map(|output| output["images"].as_array().into_iter().flatten())
            .filter(|image| matches!(image["type"].as_str(), Some("output" | "temp")))
            .min_by_key(|image| image["type"] != "output");
        let Some(image) = image else {
            bail!("the workflow produced no image (expected a PreviewImage or SaveImage node)");
        };
        let response = self
            .client
            .get(format!("{}/view", self.base))
            .query(&[
                ("filename", image["filename"].as_str().unwrap_or_default()),
                ("subfolder", image["subfolder"].as_str().unwrap_or_default()),
                ("type", image["type"].as_str().unwrap_or_default()),
            ])
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let bytes = response.error_for_status()?.bytes().await?;
        Ok(Some(GeneratedImage {
            bytes: bytes.to_vec(),
        }))
    }
}

impl ImageProvider for ComfyUi {
    async fn model_options(&self, workflow: &Workflow) -> Result<BTreeMap<String, Vec<String>>> {
        let mut result = BTreeMap::new();
        for key in workflow.mapping.models.keys() {
            let Some((class_type, input)) = workflow.model_node(key) else {
                continue;
            };
            result.insert(key.clone(), self.input_options(class_type, input).await?);
        }
        Ok(result)
    }

    async fn submit(&self, graph: &Value) -> Result<String> {
        let response = self
            .client
            .post(format!("{}/prompt", self.base))
            .json(&json!({ "prompt": graph, "client_id": self.client_id }))
            .send()
            .await
            .context("connecting to ComfyUI")?;
        let status = response.status();
        let body: Value = response.json().await.context("reading ComfyUI response")?;
        if !status.is_success() {
            bail!(
                "ComfyUI rejected the workflow: {}",
                body["error"]["message"].as_str().unwrap_or("unknown error")
            );
        }
        body["prompt_id"]
            .as_str()
            .map(String::from)
            .context("ComfyUI returned no prompt_id")
    }

    async fn wait(
        &self,
        prompt_id: &str,
        progress: &mut (dyn FnMut(f64) + Send),
    ) -> Result<WaitResult> {
        // The WebSocket only provides progress; completion is always checked via /history.
        let mut ws = match tokio_tungstenite::connect_async(&self.ws_url).await {
            Ok((ws, _)) => Some(ws),
            Err(e) => {
                tracing::warn!("ComfyUI WebSocket unavailable, polling only: {e}");
                None
            }
        };
        loop {
            if let Some(image) = self.finished(prompt_id).await? {
                return Ok(WaitResult::Done(image));
            }
            if !self.in_queue(prompt_id).await? {
                // It may have finished between the two calls.
                return Ok(match self.finished(prompt_id).await? {
                    Some(image) => WaitResult::Done(image),
                    None => WaitResult::Lost,
                });
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while let Some(socket) = ws.as_mut() {
                let message = match tokio::time::timeout_at(deadline, socket.next()).await {
                    Err(_) => break, // tick: check history again
                    Ok(Some(Ok(message))) => message,
                    Ok(_) => {
                        ws = None;
                        break;
                    }
                };
                let Message::Text(text) = message else {
                    continue;
                };
                let Ok(event) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                let data = &event["data"];
                if data["prompt_id"].as_str() != Some(prompt_id) {
                    continue;
                }
                match event["type"].as_str() {
                    Some("progress") => {
                        if let (Some(value), Some(max)) =
                            (data["value"].as_f64(), data["max"].as_f64())
                            && max > 0.0
                        {
                            progress(value / max);
                        }
                    }
                    Some("executing") if data["node"].is_null() => break,
                    Some("execution_error" | "execution_success") => break,
                    _ => {}
                }
            }
            if ws.is_none() {
                tokio::time::sleep_until(deadline).await;
            }
        }
    }

    async fn cancel(&self, prompt_id: &str) -> Result<()> {
        let running = self.in_queue(prompt_id).await?;
        self.client
            .post(format!("{}/queue", self.base))
            .json(&json!({ "delete": [prompt_id] }))
            .send()
            .await?
            .error_for_status()?;
        if running {
            // Newer ComfyUI versions only interrupt the given prompt; older ones the current one.
            self.client
                .post(format!("{}/interrupt", self.base))
                .json(&json!({ "prompt_id": prompt_id }))
                .send()
                .await?
                .error_for_status()?;
        }
        Ok(())
    }

    async fn free_memory(&self) -> Result<()> {
        self.client
            .post(format!("{}/free", self.base))
            .json(&json!({ "unload_models": true, "free_memory": true }))
            .send()
            .await
            .context("connecting to ComfyUI")?
            .error_for_status()?;
        Ok(())
    }
}
