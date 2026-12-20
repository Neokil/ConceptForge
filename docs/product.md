# Game Concept Generator

## Technical Design Document

**Version:** 5.0
**Status:** Initial implementation specification

---

# 1. Overview

A local, single-user web application that turns CSV files of game ideas (title + description) into AI-generated images through an iterative review loop.

## 1.1 Terminology

| Term          | Meaning                                                                                  |
| ------------- | ---------------------------------------------------------------------------------------- |
| **Concept**   | One imported CSV file. It is the unit of work and of batch generation.                   |
| **Entry**     | One row of that CSV (title + description). A concept contains many entries.              |
| **Iteration** | One generation round for an entry: a prompt and N images (default 4).                    |

## 1.2 Workflow

1. Import a CSV → creates a concept with one entry per row.
2. For each entry, an LLM writes an image prompt and ComfyUI generates N variants.
3. The user selects promising images, optionally writes feedback, and accepts the entry or requests another iteration.
4. The next iteration gives the LLM the previous iteration (prompt + images) and the feedback (including which images were selected). The LLM analyses the images and writes a refined text prompt; images are never fed into image generation.
5. Accepting an entry's images keeps the selected images and final image metadata and removes the remaining images and older image iterations. Once all entries' images are accepted, Modly generates a separate GLB for each selected image.
6. Review the GLBs in the 3D viewer, compare versions, and approve one or more models per selected image. The viewer can show the original textures or a gray material under a directional light. Regenerating with feedback uses Ollama and ComfyUI to make a revised source image for Modly. With no feedback, Modly uses the same reference again. Existing image approvals and generated models carry forward on upgrade.

The application runs on a Linux laptop. AI inference runs on a separate gaming PC on the local network. All output goes to a configurable directory with a predictable structure.

## 1.3 Technology Stack

| Component           | Technology                                    |
| ------------------- | --------------------------------------------- |
| Application         | Single Rust binary (axum + tokio)             |
| Frontend            | React + TypeScript (Vite), embedded in binary |
| Database            | SQLite (via sqlx)                             |
| LLM runtime         | Ollama                                        |
| Initial LLM         | Qwen3-VL 4B Instruct                          |
| Image generation    | ComfyUI                                       |
| Initial image model | Existing Flux Klein installation              |

## 1.4 Principles

1. **Keep it simple.** Build only what this document describes. One binary, one SQLite file, one background worker. No external queue, no containers, no users, no plugin system, no configuration presets. Prefer plain, direct code over abstractions that are not needed yet.
2. Ollama writes prompts, ComfyUI generates images, and Modly generates 3D models. Each service has a dedicated provider client.
3. Generation history is retained during review. Accepting an entry discards earlier iterations and unselected images.
4. Configuration = global defaults + persistent per-entry overrides.
5. All state survives restarts; SQLite is the source of truth.
6. Hosts, ports and models are configured and discovered at runtime, never hardcoded.

---

# 2. Infrastructure and Startup

| Machine      | Role                                                                     |
| ------------ | ------------------------------------------------------------------------ |
| Linux laptop | Runs the binary: UI, API, orchestration, database, output files.         |
| Gaming PC    | RTX 3070 (8 GB VRAM). Runs Ollama (port 11434), ComfyUI (port 8188) and Modly (port 8766). |

The application must remain usable (browsing, editing, deleting) while the gaming PC is offline.

The AI services must listen on the LAN, restricted by firewall rules to the laptop:

```bash
OLLAMA_HOST=0.0.0.0:11434
python main.py --listen 0.0.0.0 --port 8188
```

## 2.1 Running the Binary

```bash
conceptforge [--port 8080] [--no-browser]
```

- The web server binds to `127.0.0.1` only. It is not reachable from other machines, so there are no users and no authentication.
- As soon as the server is listening, it prints the URL, e.g. `ConceptForge running at http://localhost:8080`, and opens it in the default browser (`open` crate, i.e. `xdg-open` on Linux). `--no-browser` disables this.
- If the port is in use, exit with a clear error message.
- Settings are pre-filled so the app works without setup. Defaults for system-specific values (Ollama/ComfyUI host and port, prompt LLM, workflow, output directory, web UI port) come from `CONCEPTFORGE_*` environment variables, read from a `.env` file in the working directory if present (see `.env.example`); real environment variables win. Values saved in Settings take precedence over these defaults; unset values fall back to them. The default output directory is created on startup if it does not exist.
- The database lives in the user data directory (`~/.local/share/conceptforge/`, via the `directories` crate). Workflow templates live in `~/.local/share/conceptforge/workflows/`; the bundled default workflow is copied there on first start.

---

# 3. Configuration

## 3.1 Application Settings

One settings screen, persisted in SQLite:

| Group       | Settings                                                                                              |
| ----------- | ----------------------------------------------------------------------------------------------------- |
| Connections | Ollama, ComfyUI and Modly host + port, Modly model ID, "Test & refresh" button, connection status |
| AI defaults | Prompt LLM (vision-capable), workflow, model per loader node of that workflow                         |
| Generation  | Variants (default 4), resolution, steps, guidance, seed mode (random / fixed) |
| Storage     | Output directory (validated for existence and write permission). Can be changed at any time; existing folders are not moved, so move them yourself to keep the images. |

Generation settings are only shown if the selected workflow supports them (§3.3).

The top bar of the app shows whether Ollama, ComfyUI and Modly are reachable (checked every 10 seconds and after saving the settings).

Model lists are discovered dynamically:

- **Ollama:** `GET /api/tags` (installed), `GET /api/ps` (loaded).
- **ComfyUI:** `GET /object_info` provides the valid options for each loader node referenced by the selected workflow.
- **Modly:** `GET /model/all` lists downloaded image-to-3D models.

## 3.2 Per-Entry Overrides

Before generating an iteration, the user may override any "AI defaults" or "Generation" setting for an entry.

- Overrides are stored on the entry and apply to **all subsequent iterations** until changed again.
- Only values that differ from the defaults are stored, so entries without an override follow changes to the global defaults; an existing override is never replaced by a changed default.
- The UI marks each value as *default* or *overridden* and allows resetting an override.
- Every iteration stores a full snapshot of its effective configuration.

## 3.3 Workflow Templates

Image generation is text-to-image only. Each workflow is a ComfyUI API-format JSON file plus a mapping file that tells the backend which node inputs to set:

```text
workflows/
└── flux-klein/
    ├── standard.json          # ComfyUI workflow (API format)
    └── standard.mapping.json  # node-input mapping
```

```json
{
  "positive_prompt": { "node": "6", "input": "text" },
  "negative_prompt": { "node": "7", "input": "text" },
  "seed": { "node": "25", "input": "noise_seed" },
  "width": { "node": "27", "input": "width" },
  "height": { "node": "27", "input": "height" },
  "steps": { "node": "17", "input": "steps" },
  "guidance": { "node": "26", "input": "guidance" },
  "models": {
    "diffusion_model": { "node": "12", "input": "unet_name" },
    "text_encoder": { "node": "11", "input": "clip_name" },
    "vae": { "node": "10", "input": "vae_name" }
  }
}
```

- Every key except `positive_prompt` is optional. A setting is only used and shown in the UI if the mapping contains it.
- A key can point to one node input or to a list of node inputs that all receive the same value (e.g. width on both the latent and the scheduler node).
- The workflow must produce one output image per run; the first output image is used. The bundled workflow uses `PreviewImage` so ComfyUI only writes a temporary preview.
- **Negative prompt:** only requested from the LLM and set if `negative_prompt` is mapped.
- Each key under `models` becomes its own model dropdown; options come from `/object_info` for that node type and input.

---

# 4. Concepts, Entries and Output Files

## 4.1 CSV Import

- One import creates one concept. Its name defaults to the CSV file name and can be edited.
- The first iteration of every imported entry is queued right away.
- UTF-8, header row required, columns `title` and `description` (both required). Other columns are ignored. Rows with missing values are reported and skipped.
- Every row becomes an entry with a sequential **entry number**, starting at 1 in each concept. Numbers are unique within the concept and never reused or renumbered (not even after deletion).

## 4.2 Editing, Renaming, Deleting

- **Edit:** an entry's title and description can be edited. The next iteration uses the new values; past iterations keep the values they were generated with in their metadata.
- **Rename folder:** the folder names of a concept and of an entry can be changed independently of their name/title. The new name is sanitized, must be unique within its parent, and the folder is renamed on disk.
- **Delete:** a concept or a single entry can be deleted. This removes the database rows and the corresponding folder with all images and metadata, after a confirmation dialog in the UI. A folder that does not exist (e.g. after the output directory was changed) is skipped.
- Editing, renaming and deleting are blocked while the affected entry is generating; cancel the generation first (§6).

## 4.3 Entry Status

| Status       | Meaning                                                              |
| ------------ | -------------------------------------------------------------------- |
| `pending`    | Imported, not generated yet                                          |
| `generating` | A job for the current iteration is queued or running                 |
| `review`     | Latest iteration complete, waiting for the user                      |
| `failed`     | Latest job failed or was cancelled; can be retried/continued         |
| `images_accepted` | Selected images are final; waiting for the concept to finish image review |
| `model_review` | One or more generated models are awaiting approval |
| `accepted`   | Image review complete and all required 3D models approved; entries with no selected images can finish without a model |

A concept's progress (counts per status) is derived from its entries.

## 4.4 Directory Structure

```text
<output directory>/
└── Fantasy Locations/                  # concept folder
    └── 0001_Ancient Observatory/       # entry folder
        ├── 0001_01_meta.json
        ├── 0001_01_image-1.png
        ├── ...
        ├── 0001_02_meta.json
        └── 0001_02_image-1.png
```

- Concept folder: sanitized concept name (default). Entry folder: `<entry number, 4 digits>_<sanitized title>` (default). Both renamable (§4.2).
- Files: `<entry number>_<iteration, 2 digits>_meta.json` and `<entry number>_<iteration>_image-<variant>.<ext>`; the extension is the format returned by ComfyUI. Padding is a minimum width, not a limit. Because numbers restart per concept, file names are only unique within a concept. File names do not change when folders are renamed or titles edited.
- 3D candidates and their revised source images are stored alongside the selected image, with the model version in the filename.
- Sanitizing removes characters invalid on Linux/Windows filesystems and path separators, collapses whitespace and limits length.
- Retries only write missing variants; completed images are never overwritten.

## 4.5 Metadata JSON

Each iteration has a metadata file, written atomically (temp file + rename) and rewritten when the iteration changes (status, selection, feedback). It must be enough to understand and reproduce the generation without the database.

```json
{
  "concept": "Fantasy Locations",
  "entry": { "number": 1, "title": "Ancient Observatory", "description": "..." },
  "iteration": { "number": 2, "status": "review", "created_at": "...", "completed_at": "..." },
  "input": {
    "previous_iteration": 1,
    "selected_images": ["0001_01_image-1.png", "0001_01_image-4.png"],
    "feedback": "More magical, less industrial."
  },
  "prompts": { "positive": "...", "negative": null, "changes_made": ["More magical atmosphere"] },
  "configuration": {
    "prompt_llm": "qwen3-vl:4b-instruct",
    "workflow": "flux-klein",
    "models": { "diffusion_model": "flux-2-klein-4b.safetensors" },
    "variants": 4,
    "width": 1024, "height": 1024, "steps": 4
  },
  "review": { "selected_images": [2], "feedback": null },
  "images": [
    { "number": 1, "filename": "0001_02_image-1.png", "seed": 123456, "status": "done" }
  ],
  "error": null
}
```

`entry` holds the title/description used for this iteration. `input` is what fed into this iteration; `review` is the user's verdict on it, which becomes the next iteration's `input`.

---

# 5. Iteration Workflow

## 5.1 Generating

The user starts generation for a whole concept (all entries that are `pending`, `review` or `failed`) or for a single entry. Each entry iteration becomes one persistent job:

1. Resolve the effective configuration (defaults + overrides) and store the snapshot.
2. Generate the prompt with the LLM (§5.3).
3. Submit the workflow once per variant, each with its own seed (random, or fixed seed + variant index).
4. Download each image via `/view` as soon as it is finished, verify it and save it.
5. Write metadata, set the entry to `review` (or `failed`).

Starting generation for a `failed` entry retries its failed iteration: already generated images are kept and only missing ones are generated. If no image exists yet, the configuration snapshot is refreshed so that settings changed to fix the failure apply.

## 5.2 Review

The review screen shows the entry number, title, description, iteration number, effective configuration (default vs. overridden), the image gallery, selection controls (any number, including zero), an optional feedback field, and the actions *Accept* and *Next iteration*. A *Next to review* button jumps to the next entry of the concept that waits for review (by number, wrapping around), so the user can review one entry after another without going back to the overview.

The history view lists previous iterations with their images, selections, feedback, prompts and configuration, and has a button to open the entry folder in the system file manager.

## 5.3 LLM Prompt

One `POST /api/chat` call per iteration to a vision-capable model, with a JSON schema in the `format` parameter so the response is structured. Images are sent as base64 because Ollama runs remotely.

Input:

- Iteration 1: title, description.
- Iteration > 1: title, description, previous prompt, all images of the previous iteration with an indication which were selected, and the feedback. Earlier iterations are not included.

Output (`negative_prompt` only in the schema if the workflow supports it):

```json
{
  "positive_prompt": "...",
  "negative_prompt": "...",
  "changes_made": ["More magical atmosphere", "Less industrial architecture"]
}
```

The system prompt instructs the model to keep what the selected images do well, address the feedback, and avoid what made unselected images fail.
It also asks for a single isolated asset, framed in full from one front three-quarter angle against a plain neutral backdrop, with diffuse lighting and a clear silhouette. For scene descriptions, it chooses a signature structure or compact diorama.

---

# 6. Jobs and GPU Scheduling

- Jobs are stored in SQLite and processed by a single background worker (tokio task), one job at a time.
- On startup, unfinished jobs are resumed: completed variants are kept, ComfyUI `/history/{prompt_id}` is checked for images that finished during the downtime, and only missing ones are regenerated.
- An entry has at most one active job. Failures are isolated per entry and can be retried.
- A queued or running job can be cancelled from the UI. Running requests are aborted and submitted ComfyUI prompts are removed from the queue or interrupted. Finished images are kept; the entry becomes `failed` and *Continue* generates the missing images.
- Progress (from ComfyUI's `/ws` WebSocket) is pushed to the frontend via Server-Sent Events.

Ollama, ComfyUI and Modly share 8 GB VRAM:

- Ollama requests use `keep_alive: 0`, so the model is unloaded after each call.
- Before LLM calls, the worker calls ComfyUI `POST /free` (`unload_models: true`).
- The worker drains one concept at a time in import order, running its LLM steps before its image generations to minimise model swaps.
- Before starting Modly, the worker requests that ComfyUI releases its models. Before returning to image or prompt generation, it requests that Modly unloads its models.
- Modly run IDs are stored per image so interrupted ConceptForge sessions can resume existing runs. Failed model jobs retry missing GLBs without regenerating the images.
- If idle variants are enabled, after a minute with no work the worker rotates through images awaiting model review and queues one extra draft at a time, up to four versions per image. Regular queued jobs take priority over extra drafts.
- Model-loading or out-of-memory errors fail the job with a clear message instead of crashing the worker.

---

# 7. Data Model (SQLite)

| Table        | Fields                                                                                                         |
| ------------ | -------------------------------------------------------------------------------------------------------------- |
| `settings`   | key, value (JSON)                                                                                              |
| `concepts`   | id, name, folder_name (unique), source_filename, created_at, updated_at                                        |
| `entries`    | id, concept_id, number, title, description, status, folder_name, overrides (JSON), created_at, updated_at |
| `iterations` | id, entry_id, number, title, description, positive_prompt, negative_prompt, changes_made, review_feedback, configuration (JSON), status, error, created_at, completed_at |
| `images`     | id, iteration_id, variant, filename, seed, comfyui_prompt_id, status, selected, created_at                     |
| `model_revisions` | id, image_id, version number, parent candidate, GLB and reference filenames, feedback, prompt, provider run IDs, approval |
| `jobs`       | id, iteration_id, status, step, progress, error, attempts, created_at, updated_at                              |

Unique: `(concept_id, number)` and `(concept_id, folder_name)` on entries, `(entry_id, number)` on iterations, `(iteration_id, variant)` on images. Deleting cascades. The next iteration's input is read from the previous iteration's `review_feedback` and `selected` images.

---

# 8. Implementation (Rust)

## 8.1 Crates

| Purpose              | Crate                                                  |
| -------------------- | ------------------------------------------------------ |
| HTTP server          | `axum`                                                 |
| Async runtime        | `tokio`                                                |
| Database             | `sqlx` (SQLite, migrations)                            |
| HTTP client          | `reqwest`                                              |
| ComfyUI WebSocket    | `tokio-tungstenite`                                    |
| Serialization        | `serde`, `serde_json`                                  |
| SSE streams          | `tokio-stream`                                         |
| Seeds / IDs          | `rand`, `uuid`                                         |
| CSV                  | `csv`                                                  |
| CLI arguments        | `clap`                                                 |
| Data directory       | `directories`                                          |
| Open browser/folder  | `open`                                                 |
| Embedded frontend    | `rust-embed`                                           |
| Shared TS types      | `ts-rs`                                                |
| Errors / logging     | `anyhow`, `tracing`                                    |

## 8.2 Project Structure

```text
Cargo.toml
migrations/
src/
├── main.rs        # CLI, startup, app state, browser launch
├── api/           # HTTP handlers: settings, concepts, entries, events
├── providers/
│   ├── mod.rs     # LlmProvider, ImageProvider traits
│   ├── ollama.rs
│   └── comfyui.rs # client and model discovery
├── settings.rs    # settings, defaults and overrides
├── workflow.rs    # workflow templates and mappings
├── generation.rs  # configuration resolution, starting iterations, metadata
├── output.rs      # folder/file naming, sanitizing, atomic writes, rename, delete
├── worker.rs      # job queue + GPU scheduling
├── frontend.rs    # serves the embedded frontend
└── db.rs
frontend/          # React + TS, built to frontend/dist and embedded
                   # src/bindings/ is generated from the Rust types by `cargo test`
workflows/         # bundled default workflow (flux-klein)
```

A single crate is enough; split into a workspace only if it becomes necessary.

## 8.3 Provider Traits

```rust
pub trait LlmProvider {
    async fn list_models(&self) -> Result<Vec<String>>;
    async fn generate_prompt(&self, model: &str, ctx: &PromptContext) -> Result<PromptOutput>;
}

pub trait ImageProvider {
    async fn model_options(&self, workflow: &Workflow) -> Result<BTreeMap<String, Vec<String>>>;
    async fn submit(&self, graph: &Value) -> Result<String>; // returns the ComfyUI prompt id
    async fn wait(&self, prompt_id: &str, progress: &mut (dyn FnMut(f64) + Send)) -> Result<WaitResult>;
    async fn free_memory(&self) -> Result<()>;
}
```

Submitting and waiting are separate so the prompt id can be stored in between; after a restart the worker waits for stored ids instead of submitting again.

Implementations: `Ollama`, `ComfyUi`, used as concrete types.

## 8.4 API

| Endpoint                                  | Purpose                                     |
| ----------------------------------------- | ------------------------------------------- |
| GET/PUT `/api/settings`                   | Read / update settings                      |
| POST `/api/settings/test`                 | Test the given connections, list LLM models |
| GET `/api/status`                         | Reachability of Ollama and ComfyUI          |
| GET `/api/providers/ollama/models`        | LLM models                                  |
| GET `/api/workflows`                      | Workflows with supported settings and model options |
| POST `/api/concepts` (multipart CSV)      | Import CSV as new concept                   |
| GET `/api/concepts`                       | Concepts with status counts (dashboard)     |
| GET `/api/concepts/{id}`                  | Concept with its entries                    |
| PATCH `/api/concepts/{id}`                | Edit name / folder name                     |
| DELETE `/api/concepts/{id}`               | Delete concept, its entries and folder      |
| POST `/api/concepts/{id}/generate`        | Generate next iteration for all open entries |
| GET `/api/entries/{id}`                   | Entry with iteration history                |
| PATCH `/api/entries/{id}`                 | Edit title, description, folder name, overrides |
| DELETE `/api/entries/{id}`                | Delete entry and its folder                 |
| POST `/api/entries/{id}/generate`         | Generate next iteration for one entry       |
| POST `/api/entries/{id}/accept`           | Accept                                      |
| POST `/api/entries/{id}/reopen`           | Reopen                                      |
| POST `/api/entries/{id}/open-folder`      | Open entry folder in file manager           |
| PUT `/api/iterations/{id}/review`         | Save selection and feedback                 |
| POST `/api/jobs/{id}/retry`               | Retry failed or cancelled job               |
| POST `/api/jobs/{id}/cancel`              | Cancel queued or running job                |
| GET `/api/events`                         | SSE stream of job progress                  |
| GET `/api/images/{id}`                    | Serve an image from the output directory    |
| GET `/api/images/{id}/model`              | Download the selected image's GLB            |
| GET `/api/models/{id}`                    | Serve a model version for preview or download |
| GET `/api/models/{id}/reference`          | Serve the model version's revised reference image |
| POST `/api/models/{id}/regenerate`        | Queue another model version with optional feedback |
| POST `/api/models/{id}/approve`           | Approve a model version for its selected image |
| POST `/api/images/{id}/approve-models`    | Approve one or more versions for a selected image |

---

# 9. Roadmap

## Phase 1 – MVP (Definition of Done)

A user can:

1. Start the binary and get the UI opened in the browser.
2. Configure Ollama/ComfyUI connections, default models, generation settings and the output directory.
3. Import a CSV as a concept with stably numbered entries and output folders.
4. Generate N variants per entry (concept-wide or per entry), review, select, give feedback, and accept or iterate.
5. Override settings per entry, with overrides persisting into future iterations.
6. Edit entries, rename folders, and delete concepts or entries including their files.
7. Browse the iteration history and find every image and metadata file in the output directory.
8. Restart the application (including during generation) without losing data; failed jobs can be retried.

## Phase 2

- Side-by-side iteration comparison.
- Export accepted entries.
- Additional LLM providers.

## Phase 3

- Automatic visual evaluation.
- Consistency controls across entries.
- Additional generation backends.
