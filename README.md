# ConceptForge

ConceptForge turns a CSV of game ideas into concept art. Each row (title and description) gets an image prompt written by an LLM and a set of images generated with ComfyUI. You pick the images you like, add feedback, and iterate until you accept the result.

It runs locally as a single binary with a web UI. The AI services can run on the same machine or on another one on your network, such as a gaming PC.

## Requirements

On the machine that does the AI work (needs a GPU):

- **[Ollama](https://ollama.com)** with a vision-capable model, e.g.:

  ```bash
  ollama pull qwen3-vl:4b-instruct
  ```

- **[ComfyUI](https://www.comfy.org)** with a text-to-image model, e.g. Flux Klein.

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

4. Generate, review, select images, give feedback, and iterate or accept.

Images and metadata are written to the output directory as `<concept>/<number>_<title>/`.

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
