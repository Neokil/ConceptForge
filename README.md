# ConceptForge

ConceptForge turns a CSV of game ideas into concept art. Each row (title and description) gets an image prompt written by an LLM and a set of images generated with ComfyUI. You pick the images you like, add feedback, and iterate until you accept the result.

It runs locally as a single binary with a web UI. The AI services can run on the same machine or on another one on your network, such as a gaming PC.

## Texture-Improver

Open **Texture-Improver** in the top bar, then choose any generated character rig or object model.

- **Upscale texture** creates one 2× or 4× version (up to 8192 px per side; sizes before and after are shown) (needs the `4x-UltraSharp` model in ComfyUI). Toggle between *Original* and *Upscaled 2×* on the model, then accept or cancel.
- **Refine texture**: click the model to select an area (a green circle follows the cursor; the selected area turns 50% green), optionally describe the change, and generate three versions. Switch between the original and the three versions on the model, then accept one, refine one again with another prompt, or cancel.

Accepting replaces only the base-color texture of the model file; mesh, rig and animations are unchanged. The first original is kept, so **Restore original texture** brings it back. The edit works on the texture atlas around the clicked point, so a region split across UV islands may need more than one pass.

## Requirements

On the machine that does the AI work (needs a GPU):

- **[Ollama](https://ollama.com)** with a vision-capable model, e.g.:

  ```bash
  ollama pull qwen3-vl:4b-instruct
  ```

- **[ComfyUI](https://www.comfy.org)** with a text-to-image model, e.g. Flux Klein.
- **[Modly](https://modly3d.app/)** with a downloaded image-to-3D model. In **Settings**, set its LAN host and port and choose a model ID. By default ConceptForge uses the ComfyUI host from `.env`, port `8766`, and `hunyuan3d-21-lowvram/generate`.

If they run on a different machine than ConceptForge, start them so they listen on the network:

```bash
OLLAMA_HOST=0.0.0.0:11434 ollama serve
python main.py --listen 0.0.0.0 --port 8188   # in the ComfyUI folder
```

Only allow access from your own machine in the firewall; neither service has authentication.

## Getting Started

1. Start the binary:

   ```bash
   conceptforge [--port 8080] [--no-browser]
   ```

   It prints `ConceptForge running at http://localhost:8080` and opens it in your browser. The UI is only reachable from the local machine.

2. Settings are pre-filled, so this works without setup if the defaults fit. To set defaults for your machines, copy `.env.example` to `.env` (in the directory you start the app from) and adjust the hosts, model and output directory. Anything you change in **Settings** takes precedence over `.env`.

3. Import a CSV with the columns `title` and `description`:

   ```csv
   title,description
   Ancient Observatory,A mysterious ancient observatory powered by clockwork.
   ```

   To mix objects and characters in one concept, add the optional `type` and `animations` columns. Blank types default to `object`. A character's `animations` cell contains a JSON array, with a `name` and `prompt` for each clip:

   ```csv
   title,description,type,animations
   Ancient Observatory,A mysterious ancient observatory powered by clockwork.,object,
   Scout,A traveller with a green cloak.,character,"[{""name"":""Walk"",""prompt"":""Walk forward at a steady pace.""}]"
   ```

   Character entries let you edit the required animations and approve one straight-on A-pose reference. See [Character workflow](#character-workflow) for the generation and review steps.

4. Generate, review, select images, give feedback, and iterate or accept. Image batches run one concept at a time in import order, writing its prompts before generating its images.
5. Accepting an entry's images keeps the selected images and final image metadata and removes earlier image iterations and unselected variants. As soon as an object's images are accepted, Modly generates a separate GLB for each selected image. Existing image-approved concepts enter this stage on startup; their existing files and image history are kept.
6. ConceptForge uses the selected Modly model for the shape, then runs **Prepare for Game** (longest side scaled to 1 m) and **TRELLIS.2 Texture Mesh** to bake color into the final GLB. **3D model quality** on each entry controls the triangle budget and texture atlas: Low uses 5,000 triangles and 1K, Standard uses 20,000 and 1K, and High uses 50,000 and 2K. Auto uses the longest described dimension (up to 0.5 m is Low; 1.5 m or more is High), estimates from the asset title when dimensions are missing, and falls back to Standard. Install the TRELLIS.2 extension's Texture Mesh weights in Modly. To generate only the shape, turn off **Prepare game assets and bake textures** under the Modly connection in **Settings**.
   In **3D models**, rotate and zoom the model, switch between revisions, and download a GLB. Turn off textures for a gray preview with sharper directional shadows; the exported GLB is unchanged.
7. Enter feedback to create a revised reference image with Ollama and ComfyUI before running Modly again, or leave feedback blank to reuse the same reference. If a candidate includes part of the ground, use **Regenerate without ground**. **Settings → Default generation settings** excludes ground from newly generated references by default. The **Idle model queue** toggle on the Concepts page is off by default. When on, it queues extra versions for images still awaiting review after a minute without work, up to four versions per image.
8. Compare models from all selected images side by side with synchronized rotate, pan, and zoom. Approve one model per image or discard that image's models to skip further 3D generation for it. The source image and existing files are kept. An entry is done when every selected image's model review is resolved. If generation fails, retry the remaining models from the entry page. Jobs that fail for transient reasons (a dropped connection or a timeout) are queued again automatically up to three times, behind all other waiting jobs; other failures stay failed until you retry them.

Images, GLBs and metadata are written to `<output directory>/<concept>/<number>_<title>/`. The bundled workflow uses ComfyUI temporary previews instead of saving a second permanent copy. Modly also keeps its own output in its `ConceptForge` collection.

## Guided entry page

Each entry shows a timeline (objects: Images, 3D model; characters: Front reference, Model & rig, Animations) and only the controls for the current step. Click a finished step to go back to it, for example to change the images when a model does not generate cleanly. Approving a step starts the next one (a single-image character begins rigging as soon as its front reference is approved) and opens the next item waiting for review. When nothing is left in a collection, a dialog offers to continue with another collection that has open reviews.

## Character workflow

### Required nodes and models

| Tool | Install or enable | Used for |
|---|---|---|
| **Ollama** | A vision-capable prompt model, `qwen3-vl:4b-instruct` by default | Writes the front-reference prompt and reviews earlier image variants on subsequent iterations. |
| **ComfyUI** | A current build with `UNETLoader`, `CLIPLoader`, `VAELoader`, `CLIPTextEncode`, `EmptyFlux2LatentImage`, `KSampler`, `VAEDecode`, `PreviewImage`, `LoadImage`, `VAEEncode`, and `ReferenceLatent` | Front images use the bundled Flux Klein graph. Additional angles add `LoadImage`, `VAEEncode`, and `ReferenceLatent` to condition on the approved front image. Install the workflow weights `flux3-image-klein-int8-convrot.safetensors`, `qwen3vl_4b_int8_convrot.safetensors`, and `flux2-vae.safetensors` in the diffusion-model, text-encoder, and VAE directories, respectively. |
| **Modly — Pixal3D extension** | **Image to 3D** (`pixal3d/generate`) and **Multi-Image to 3D** (`pixal3d/generate-mv`) | Install the weights that Modly lists for both nodes. The multi-image node uses **Declared roles**; install the DA3 weight group as well if your extension version marks it required in Models. |
| **Modly — UniRig Process Extension** | **Rig Mesh** (`unirig-process-extension/rig-mesh`) and a working UniRig runtime | The companion invokes the installed `processor.py` using UniRig's Python environment. |
| **Modly — Kimodo SOMA RP extension** | **Animate Rigged Mesh** (`kimodo-soma-rp/animate-rigged-mesh`) and the Kimodo SOMA RP weights | Generates one animated GLB from a rigged GLB and a clip prompt. The text-to-motion preview node does not substitute for this node. |

No manually saved Modly workflows are needed. The object workflow still uses the image-to-3D node selected in **Settings → Modly**, **Prepare for Game** (`prepare_for_game`), and **TRELLIS.2 Texture Mesh** (`trellis2/refine`) when texture baking is enabled.

### Generate and review

1. Importing a character automatically queues its first front A-pose reference generation. After approving one front image, use the default **Single image** mode for a direct Pixal3D run or switch to **Multiple images** to generate and approve up to three additional angles. Angle jobs use Flux Klein with the approved front image as their reference. The multi-image node receives the approved images in consecutive slots with their declared camera roles.
2. **Generate rig** runs Pixal3D at 1024 (set `CONCEPTFORGE_PIXAL3D_RESOLUTION=1536` for more detail; it did not finish on a low-VRAM GPU) with a 2048-pixel texture atlas in either input mode, then runs UniRig. Inspect the skeleton overlay and rotate a joint to check its effect on the mesh. Approve a rig to unlock animation generation. Switching modes does not delete your front reference, approved angles, or earlier rig versions.
3. Approving a rig queues the required animations one after another; review and approve each clip. The newest steps (animations, then the rig) appear above the older reference images.
4. Texture work lives on its own **Texture-Improver** page (see below), so the character page only handles rig and clips.
5. Approvals belong to a specific rig and animation prompt. A character is done when its selected rig and every required clip have been approved.

Stock Modly 0.5.2 cannot upload the auxiliary images or run UniRig over HTTP, so run the companion on the Modly host with the same workspace and UniRig interpreter that Modly uses. On Windows, double-click `tools/start-modly-companion-windows.bat` or create a shortcut to it. It first runs `git pull --ff-only` in the ConceptForge folder and stops a companion that is already listening on the port, so running it again updates and restarts the companion (`run-modly-companion-windows.bat` starts it without updating). Supply the UniRig extension folder as the first argument, the Modly workspace as the second, and the Python executable as the third if it is outside UniRig's `venv\Scripts` folder:

```text
"F:\Repos\ConceptForge\tools\start-modly-companion-windows.bat" "F:\path\to\unirig-process-extension" "F:\Modly-Models\workspace"
```

The launcher prompts for missing paths it cannot infer. You can also set `CONCEPTFORGE_UNIRIG_DIR`, `CONCEPTFORGE_MODLY_WORKSPACE`, and `CONCEPTFORGE_UNIRIG_PYTHON` as Windows user environment variables.

To start the companion directly from PowerShell instead:

```powershell
python tools/modly_character_companion.py --workspace 'F:\Modly-Models\workspace' `
  --processor '<UniRig extension>\processor.py' --python '<Python executable used by UniRig>'
```

After UniRig finishes, ConceptForge names the main bones (`Hips`, `Spine`, `Chest`, `Neck`, `Head`, arms and legs) from the skeleton's shape, because UniRig's `bone_N` names differ per character and Kimodo cannot map them. The renamed rig is uploaded to the companion, so **pull and restart the companion** after updating ConceptForge.

The companion listens on `0.0.0.0:8767` by default, so no bind address is needed. Restrict access to this port to the ConceptForge host in the Modly machine's firewall. Set `CONCEPTFORGE_CHARACTER_BRIDGE` to the Modly host's reachable URL in ConceptForge's `.env` (for example, `http://10.30.0.24:8767`). No token is needed on a trusted LAN. To enable authentication, set the same `CONCEPTFORGE_CHARACTER_TOKEN` (at least 32 characters) in both environments.

## Files and configuration

The database and workflow templates live in `~/.local/share/conceptforge/`. To use your own ComfyUI workflow, export it in API format and add it with a mapping file to `workflows/` there (see `docs/product.md` §3.3).

## Building from Source

Requires Rust and Node.js.

```bash
make run                         # build if needed and start
make run ARGS="--port 9000"      # pass options to the binary
make build                       # binary: target/release/conceptforge
make test                        # Rust tests + frontend type-check
```

For frontend development, run the binary and `npm run dev` in `frontend/` (proxies `/api` to port 8080). After changing API types in Rust, run `cargo test` to regenerate `frontend/src/bindings/`.
