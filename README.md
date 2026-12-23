# ConceptForge

ConceptForge turns a CSV of game ideas into concept art. Each row (title and description) gets an image prompt written by an LLM and a set of images generated with ComfyUI. You pick the images you like, add feedback, and iterate until you accept the result.

It runs locally as a single binary with a web UI. The AI services can run on the same machine or on another one on your network, such as a gaming PC.

## Texture-Improver

Open **Texture-Improver** in the top bar, then choose any generated 3D model.

- **Upscale texture** creates one 2× or 4× version (up to 8192 px per side; sizes before and after are shown) (needs the `4x-UltraSharp` model in ComfyUI). Toggle between *Original* and *Upscaled 2×* on the model, then accept or cancel.
- **Refine texture**: click the model to select an area (a green circle follows the cursor; the selected area turns 50% green), optionally describe the change, and generate three versions. Switch between the original and the three versions on the model, then accept one, refine one again with another prompt, or cancel.

Accepting replaces only the base-color texture of the model file; the mesh is unchanged. The first original is kept, so **Restore original texture** brings it back. The edit works on the texture atlas around the clicked point, so a region split across UV islands may need more than one pass.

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

4. Generate, review, select images, give feedback, and iterate or accept. Image batches run one concept at a time in import order, writing its prompts before generating its images.
5. Accepting an entry's images keeps the selected images and final image metadata and removes earlier image iterations and unselected variants. As soon as an object's images are accepted, Modly generates a separate GLB for each selected image. Existing image-approved concepts enter this stage on startup; their existing files and image history are kept.
6. ConceptForge uses the selected Modly model for the shape, then runs **Prepare for Game** (longest side scaled to 1 m) and **TRELLIS.2 Texture Mesh** to bake color into the final GLB. **3D model quality** on each entry controls the triangle budget and texture atlas: Low uses 5,000 triangles and 1K, Standard uses 20,000 and 1K, and High uses 50,000 and 2K. Auto uses the longest described dimension (up to 0.5 m is Low; 1.5 m or more is High), estimates from the asset title when dimensions are missing, and falls back to Standard. Install the TRELLIS.2 extension's Texture Mesh weights in Modly. To generate only the shape, turn off **Prepare game assets and bake textures** under the Modly connection in **Settings**.
   In **3D models**, rotate and zoom the model, switch between revisions, and download a GLB. Turn off textures for a gray preview with sharper directional shadows; the exported GLB is unchanged.
7. Enter feedback to create a revised reference image with Ollama and ComfyUI before running Modly again, or leave feedback blank to reuse the same reference. If a candidate includes part of the ground, use **Regenerate without ground**. **Settings → Default generation settings** excludes ground from newly generated references by default. The **Idle model queue** toggle on the Concepts page is off by default. When on, it queues extra versions for images still awaiting review after a minute without work, up to four versions per image.
8. Compare models from all selected images side by side with synchronized rotate, pan, and zoom. Approve one model per image or discard that image's models to skip further 3D generation for it. The source image and existing files are kept. An entry is done when every selected image's model review is resolved. If generation fails, retry the remaining models from the entry page. Jobs that fail for transient reasons (a dropped connection or a timeout) are queued again automatically up to three times, behind all other waiting jobs; other failures stay failed until you retry them.

Images, GLBs and metadata are written to `<output directory>/<concept>/<number>_<title>/`. The bundled workflow uses ComfyUI temporary previews instead of saving a second permanent copy. Modly also keeps its own output in its `ConceptForge` collection.

## Guided entry page

Each entry shows a timeline (Images, 3D model) and only the controls for the current step. Click a finished step to go back to it, for example to change the images when a model does not generate cleanly. Approving a step starts the next one (a single-image character begins rigging as soon as its front reference is approved) and opens the next item waiting for review. When nothing is left in a collection, a dialog offers to continue with another collection that has open reviews.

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
