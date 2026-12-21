//! Modly's image-to-3D workflow API.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use serde_json::{Value, json};

pub const TEXTURE_MODEL: &str = "trellis2/refine";

pub struct Modly {
    client: reqwest::Client,
    pub base: String,
}

#[derive(Deserialize)]
pub struct Run {
    pub status: RunStatus,
    pub progress: f64,
    pub output_url: Option<String>,
    pub error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Pending,
    Running,
    Done,
    Error,
    Cancelled,
    Interrupted,
}

impl Modly {
    pub fn new(base: String) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("building Modly HTTP client");
        Self { client, base }
    }

    pub async fn models(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Model {
            id: String,
            downloaded: bool,
            tags: Vec<String>,
        }
        let models: Vec<Model> = self
            .client
            .get(format!("{}/model/all", self.base))
            .send()
            .await
            .context("connecting to Modly")?
            .error_for_status()?
            .json()
            .await?;
        Ok(models
            .into_iter()
            .filter(|model| {
                model.downloaded
                    && model.id.ends_with("/generate")
                    && model.tags.iter().any(|tag| tag == "image-to-3d")
            })
            .map(|model| model.id)
            .collect())
    }

    pub async fn health(&self) -> Result<()> {
        self.client
            .get(format!("{}/health", self.base))
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .context("checking Modly health")?
            .error_for_status()?;
        Ok(())
    }

    pub async fn unload(&self) -> Result<()> {
        self.client
            .post(format!("{}/model/unload-all", self.base))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .context("unloading Modly models")?
            .error_for_status()?;
        Ok(())
    }

    pub async fn submit(
        &self,
        filename: String,
        bytes: Vec<u8>,
        model: &str,
        params: Value,
    ) -> Result<String> {
        #[derive(Deserialize)]
        struct Submitted {
            run_id: String,
        }
        let mime = match crate::output::image_extension(&bytes) {
            Some("png") => "image/png",
            Some("jpg") => "image/jpeg",
            Some("webp") => "image/webp",
            _ => bail!("Modly input must be a PNG, JPEG or WebP image"),
        };
        let form = Form::new()
            .text("model_id", model.to_owned())
            .text("collection", "ConceptForge")
            .text("params", params.to_string())
            .part(
                "image",
                Part::bytes(bytes).file_name(filename).mime_str(mime)?,
            );
        let response = self
            .client
            .post(format!("{}/workflow-runs/from-image", self.base))
            .multipart(form)
            .send()
            .await
            .context("submitting image to Modly")?;
        if !response.status().is_success() {
            let status = response.status();
            bail!("Modly returned {status}: {}", response.text().await?);
        }
        Ok(response.json::<Submitted>().await?.run_id)
    }

    pub async fn prepare_for_game(&self, geometry_url: &str, target_faces: u32) -> Result<String> {
        #[derive(Deserialize)]
        struct Prepared {
            url: String,
        }
        let path = workspace_path(geometry_url)?;
        let response = self
            .client
            .post(format!("{}/optimize/op/prepare_for_game", self.base))
            .timeout(Duration::from_secs(5 * 60))
            .json(&json!({ "path": path, "params": { "target_faces": target_faces } }))
            .send()
            .await
            .context("running Modly Prepare for Game")?;
        if !response.status().is_success() {
            let status = response.status();
            bail!(
                "Modly Prepare for Game returned {status}: {}",
                response.text().await?
            );
        }
        let prepared: Prepared = response.json().await?;
        Ok(workspace_path(&prepared.url)?.to_owned())
    }

    pub async fn status(&self, id: &str) -> Result<Option<Run>> {
        let response = self
            .client
            .get(format!("{}/workflow-runs/{id}", self.base))
            .send()
            .await
            .context("checking Modly generation")?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(response.error_for_status()?.json().await?))
    }

    pub async fn cancel(&self, id: &str) -> Result<()> {
        let response = self
            .client
            .post(format!("{}/workflow-runs/{id}/cancel", self.base))
            .send()
            .await
            .context("cancelling Modly generation")?;
        if response.status() != StatusCode::NOT_FOUND {
            response.error_for_status()?;
        }
        Ok(())
    }

    /// Why Kimodo fell back to its preview, read from the metadata beside the output.
    pub async fn kimodo_failure(&self, output: &str) -> Option<String> {
        let dir = output.rsplit_once('/')?.0;
        let bytes = self.fetch(&format!("{dir}/metadata.json")).await.ok()?;
        let metadata: Value = serde_json::from_slice(&bytes).ok()?;
        metadata["retarget_error_message"]
            .as_str()
            .or_else(|| metadata["fallback_reason"].as_str())
            .map(str::to_owned)
    }

    pub async fn download(&self, path: &str) -> Result<Vec<u8>> {
        let bytes = self.fetch(path).await?;
        if bytes.len() < 20
            || !bytes.starts_with(b"glTF\x02\0\0\0")
            || u32::from_le_bytes(bytes[8..12].try_into()?) as usize != bytes.len()
            || &bytes[16..20] != b"JSON"
        {
            bail!("Modly did not return a valid GLB 2.0 file");
        }
        Ok(bytes)
    }

    async fn fetch(&self, path: &str) -> Result<Vec<u8>> {
        let path = workspace_path(path)?;
        let mut url = reqwest::Url::parse(&self.base)?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| anyhow::anyhow!("invalid Modly URL"))?;
            segments.clear().push("workspace");
            for segment in path.split('/') {
                segments.push(segment);
            }
        }
        let bytes = self
            .client
            .get(url)
            .send()
            .await
            .context("downloading Modly output")?
            .error_for_status()?
            .bytes()
            .await?;
        Ok(bytes.to_vec())
    }
}

fn workspace_path(url: &str) -> Result<&str> {
    let path = url
        .strip_prefix("/workspace/")
        .context("Modly returned an invalid output path")?;
    if path
        .split('/')
        .any(|part| matches!(part, "" | "." | "..") || part.contains(['\\', ':']))
    {
        bail!("Modly returned an invalid output path");
    }
    Ok(path)
}

/// A game-ready export must contain an embedded base-color image used by a mesh.
pub fn has_baked_color(bytes: &[u8]) -> Result<bool> {
    let chunk_size = u32::from_le_bytes(
        bytes
            .get(12..16)
            .context("missing GLB JSON chunk")?
            .try_into()?,
    ) as usize;
    let json: Value = serde_json::from_slice(
        bytes
            .get(20..20 + chunk_size)
            .context("truncated GLB JSON chunk")?,
    )?;
    let primitives = json["meshes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|mesh| mesh["primitives"].as_array().into_iter().flatten());
    for primitive in primitives {
        if let Some(material) = primitive["material"].as_u64()
            && let Some(texture) = json["materials"][material as usize]["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64()
            && let Some(source) = json["textures"][texture as usize]["source"].as_u64()
        {
            let image = &json["images"][source as usize];
            if image["bufferView"].is_u64() || image["uri"].as_str().is_some_and(|uri| uri.starts_with("data:image/")) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
