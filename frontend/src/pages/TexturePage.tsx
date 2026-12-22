import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, characterOutputUrl, modelUrl, type TextureModel } from "../api";
import { ErrorText } from "../components/common";
import type { createModelComparison, TexturePick } from "../modelPreview";

type Comparison = ReturnType<typeof createModelComparison>;
type Version = { label: string; canvas: HTMLCanvasElement };

const sizeOf = (image: CanvasImageSource) => image as unknown as { width: number; height: number };

function newCanvas(width: number, height: number) {
  const element = document.createElement("canvas");
  element.width = width;
  element.height = height;
  return element;
}

function copyOf(source: CanvasImageSource) {
  const { width, height } = sizeOf(source);
  const result = newCanvas(width, height);
  result.getContext("2d")!.drawImage(source, 0, 0);
  return result;
}

const toBlob = (element: HTMLCanvasElement) =>
  new Promise<Blob>((resolve, reject) =>
    element.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("Could not encode the texture"))), "image/png"));

const loadImage = (url: string) =>
  new Promise<HTMLImageElement>((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Could not read the generated image"));
    image.src = url;
  });

/** The square atlas region around the picked point, with a mask for Flux and a feathered mask for compositing. */
function region(pick: TexturePick, radius: number, source: HTMLCanvasElement) {
  const { width, height } = source;
  const side = Math.min(Math.ceil((radius * 2) / 16) * 16, Math.floor(Math.min(width, height, 1024) / 16) * 16);
  const cx = pick.u * width;
  const cy = pick.v * height;
  const x = Math.round(Math.min(Math.max(cx - side / 2, 0), width - side));
  const y = Math.round(Math.min(Math.max(cy - side / 2, 0), height - side));
  const center = { x: cx - x, y: cy - y };
  const r = Math.min(radius, side / 2);

  const crop = newCanvas(side, side);
  crop.getContext("2d")!.drawImage(source, x, y, side, side, 0, 0, side, side);

  const feather = (inner: string, outer: string, background?: string) => {
    const mask = newCanvas(side, side);
    const context = mask.getContext("2d")!;
    if (background) {
      context.fillStyle = background;
      context.fillRect(0, 0, side, side);
    }
    const gradient = context.createRadialGradient(center.x, center.y, r * 0.82, center.x, center.y, r);
    gradient.addColorStop(0, inner);
    gradient.addColorStop(1, outer);
    context.fillStyle = gradient;
    context.beginPath();
    context.arc(center.x, center.y, r, 0, Math.PI * 2);
    context.fill();
    return mask;
  };
  return { x, y, side, crop, flux: feather("#fff", "#000", "#000"), alpha: feather("rgba(255,255,255,1)", "rgba(255,255,255,0)") };
}

const PAGE_SIZE = 20;

export function TexturePage() {
  const [models, setModels] = useState<TextureModel[]>();
  const [collection, setCollection] = useState("");
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(0);
  const [open, setOpen] = useState<{ kind: string; id: number }>();
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => api.textureModels().then(setModels).catch((failure: Error) => setError(failure.message)), []);
  useEffect(() => { void load(); }, [load]);

  const collections = useMemo(() => [...new Set((models ?? []).map((item) => item.collection))], [models]);
  const matches = useMemo(() => {
    const words = search.toLowerCase().split(/\s+/).filter(Boolean);
    return (models ?? []).filter((item) =>
      (!collection || item.collection === collection)
      && words.every((word) => `${item.entry} ${item.label} ${item.collection}`.toLowerCase().includes(word)));
  }, [models, collection, search]);
  const pages = Math.max(1, Math.ceil(matches.length / PAGE_SIZE));
  const shown = matches.slice(page * PAGE_SIZE, (page + 1) * PAGE_SIZE);
  const model = models?.find((candidate) => candidate.kind === open?.kind && candidate.id === open.id);

  // Keep the page in range when filters shrink the list.
  useEffect(() => { if (page >= pages) setPage(pages - 1); }, [page, pages]);

  return (
    <>
      <h1>Texture-Improver</h1>
      <p className="hint">Upscale a model's whole texture or refine one area of it. Accepted changes replace the model's texture; the original can be restored.</p>
      <ErrorText error={error} />
      {!models ? <p className="hint">Loading models…</p> : models.length === 0 ? (
        <p className="hint">No generated 3D models yet.</p>
      ) : (
        <>
          <div className="row texture-filters">
            <label>
              <span>Concept</span>
              <select value={collection} onChange={(event) => { setCollection(event.target.value); setPage(0); }}>
                <option value="">All concepts</option>
                {collections.map((name) => <option key={name} value={name}>{name}</option>)}
              </select>
            </label>
            <label className="grow">
              <span>Search models</span>
              <input value={search} placeholder="Name, image or version…" onChange={(event) => { setSearch(event.target.value); setPage(0); }} />
            </label>
            <span className="hint">{matches.length} version{matches.length === 1 ? "" : "s"}</span>
          </div>
          {matches.length === 0 ? <p className="hint">Nothing matches these filters.</p> : (
            <div className="texture-cards">
              {shown.map((item) => (
                <button key={`${item.kind}:${item.id}`} className="texture-card" onClick={() => setOpen({ kind: item.kind, id: item.id })}>
                  {item.preview ? <img src={item.preview} alt="" loading="lazy" /> : <div className="placeholder">No preview</div>}
                  <strong>{item.entry}</strong>
                  <span>{item.label}{item.has_backup ? " · improved" : ""}</span>
                  <span className="hint">{item.collection}</span>
                </button>
              ))}
            </div>
          )}
          {pages > 1 && (
            <div className="row texture-pages">
              <button disabled={page === 0} onClick={() => setPage(page - 1)}>Previous</button>
              <span>Page {page + 1} of {pages}</span>
              <button disabled={page >= pages - 1} onClick={() => setPage(page + 1)}>Next</button>
            </div>
          )}
        </>
      )}
      {model && (
        <div className="dialog-backdrop" onMouseDown={(event) => { if (event.target === event.currentTarget) setOpen(undefined); }}>
          <div className="dialog texture-dialog" role="dialog" aria-label="Improve texture">
            <div className="row">
              <h2>{model.entry} · {model.label}</h2>
              <button onClick={() => setOpen(undefined)}>Close</button>
            </div>
            <Workspace key={`${model.kind}:${model.id}:${model.filename}`} model={model} reload={load} />
          </div>
        </div>
      )}
    </>
  );
}

function Workspace({ model, reload }: { model: TextureModel; reload: () => Promise<unknown> }) {
  const gallery = useRef<HTMLDivElement>(null);
  const viewport = useRef<HTMLDivElement>(null);
  const renderer = useRef<Comparison | null>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const frame = useRef(0);
  const measured = useRef(0);
  const last = useRef({ r: 24, hit: false });
  const pending = useRef(0);

  const [ready, setReady] = useState(false);
  const [atlas, setAtlas] = useState<{ imageIndex: number; original: HTMLCanvasElement }>();
  const [mode, setMode] = useState<"upscale" | "refine">("upscale");
  const [base, setBase] = useState<HTMLCanvasElement>();
  const [variants, setVariants] = useState<HTMLCanvasElement[]>([]);
  const [active, setActive] = useState(0);
  const [pick, setPick] = useState<TexturePick>();
  const [radius, setRadius] = useState(96);
  const [brush, setBrush] = useState<{ x: number; y: number; r: number; hit: boolean }>();
  const [prompt, setPrompt] = useState("");
  const [strength, setStrength] = useState(0.55);
  const [scale, setScale] = useState<2 | 4>(2);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const url = `${model.kind === "character" ? characterOutputUrl(model.id) : modelUrl(model.id)}?v=${encodeURIComponent(model.filename)}`;
  const original = atlas?.original;
  const current = base ?? original;
  const versions: Version[] = original ? [
    { label: "Original", canvas: original },
    ...(base && base !== original ? [{ label: "Base", canvas: base }] : []),
    ...variants.map((canvas, index) => ({ label: mode === "upscale" ? `Upscaled ${Math.round(canvas.width / original.width)}×` : `Version ${index + 1}`, canvas })),
  ] : [];
  const reviewing = variants.length > 0;
  const selecting = mode === "refine" && !reviewing;

  useEffect(() => {
    let alive = true;
    const host = gallery.current;
    const view = viewport.current;
    if (!host || !view) return;
    void import("../modelPreview").then(({ createModelComparison }) => {
      if (!alive) return;
      const comparison = createModelComparison(host);
      renderer.current = comparison;
      comparison.add(view, url, (hasTextures) => {
        const color = comparison.baseColors()[0];
        if (!hasTextures || !color) {
          setError("This model has no base-color texture to improve.");
          return;
        }
        setAtlas({ imageIndex: color.imageIndex, original: copyOf(color.image) });
        setReady(true);
      }, () => setError("3D preview unavailable"));
    }).catch(() => { if (alive) setError("3D preview unavailable"); });
    return () => {
      alive = false;
      renderer.current?.dispose();
      renderer.current = null;
    };
  }, [url]);

  const show = (version: Version | undefined, index: number) => {
    setActive(index);
    if (atlas) renderer.current?.setBaseColor(atlas.imageIndex, !version || index === 0 ? undefined : version.canvas);
  };

  const clearSelection = () => {
    setPick(undefined);
    setBrush(undefined);
    renderer.current?.highlight(undefined, radius);
  };

  const reset = () => {
    clearSelection();
    setBase(undefined);
    setVariants([]);
    setActive(0);
    setError(null);
    if (atlas) renderer.current?.setBaseColor(atlas.imageIndex, undefined);
  };

  const switchMode = (next: "upscale" | "refine") => {
    if (next === mode) return;
    reset();
    setMode(next);
  };

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const upscale = () => original && run(async () => {
    const form = new FormData();
    form.set("image", await toBlob(original), "texture.png");
    form.set("strength", String(strength));
    form.set("scale", String(scale));
    const result = await api.upscaleTexture(model.kind, model.id, form);
    const image = await loadImage(`data:image/png;base64,${result.images[0]}`);
    const upscaled = copyOf(image);
    setVariants([upscaled]);
    setActive(1);
    renderer.current?.setBaseColor(atlas!.imageIndex, upscaled);
  });

  const refine = () => pick && current && atlas && run(async () => {
    if (pick.imageIndex !== atlas.imageIndex) throw new Error("Select an area of the model's main texture.");
    const area = region(pick, radius, current);
    const form = new FormData();
    form.set("image", await toBlob(area.crop), "crop.png");
    form.set("mask", await toBlob(area.flux), "mask.png");
    form.set("prompt", prompt);
    const result = await api.refineTexture(model.kind, model.id, form);
    const made: HTMLCanvasElement[] = [];
    for (const encoded of result.images) {
      const patch = newCanvas(area.side, area.side);
      const context = patch.getContext("2d")!;
      context.drawImage(await loadImage(`data:image/png;base64,${encoded}`), 0, 0, area.side, area.side);
      context.globalCompositeOperation = "destination-in";
      context.drawImage(area.alpha, 0, 0);
      const texture = copyOf(current);
      texture.getContext("2d")!.drawImage(patch, area.x, area.y);
      made.push(texture);
    }
    clearSelection();
    setVariants(made);
    const first = (base && base !== original ? 2 : 1);
    setActive(first);
    renderer.current?.setBaseColor(atlas.imageIndex, made[0]);
  });

  const refineAgain = () => {
    const chosen = versions[active];
    if (!chosen || active === 0) return;
    clearSelection();
    setBase(chosen.canvas);
    setVariants([]);
    setActive(1);
    renderer.current?.setBaseColor(atlas!.imageIndex, chosen.canvas);
  };

  const accept = () => {
    const chosen = versions[active];
    if (!chosen || active === 0 || !atlas) return;
    void run(async () => {
      const form = new FormData();
      form.set("image", await toBlob(chosen.canvas), "texture.png");
      form.set("image_index", String(atlas.imageIndex));
      form.set("revision", model.filename);
      await api.applyTexture(model.kind, model.id, form);
      await reload();
    });
  };

  const restore = () => run(async () => {
    await api.revertTexture(model.kind, model.id);
    await reload();
  });

  const side = original ? Math.max(original.width, original.height) : 0;
  const upscalable = side > 0 && side * scale <= 8192;
  const megapixels = (w: number, h: number) => ((w * h) / 1e6).toFixed(1);

  return (
    <section className="texture-workspace">
      <div className="model-gallery gallery" ref={gallery}>
        <div className={`model-viewport${selecting ? " selecting" : ""}`} ref={viewport} tabIndex={0} aria-label="Model texture preview"
          onPointerDownCapture={(event) => { pointer.current = { x: event.clientX, y: event.clientY }; }}
          onPointerMove={(event) => {
            if (!selecting) return;
            const { clientX, clientY } = event;
            const bounds = event.currentTarget.getBoundingClientRect();
            const x = clientX - bounds.left, y = clientY - bounds.top;
            // Raycasting a skinned mesh is expensive: move the circle every frame, re-measure at most every 150 ms.
            const now = performance.now();
            if (now - measured.current > 150) {
              measured.current = now;
              const found = renderer.current?.pick(clientX, clientY, radius);
              last.current = { r: found?.screenRadius ?? last.current.r, hit: !!found };
            }
            cancelAnimationFrame(frame.current);
            frame.current = requestAnimationFrame(() => setBrush({ x, y, ...last.current }));
          }}
          onPointerLeave={() => setBrush(undefined)}
          onClick={(event) => {
            const start = pointer.current;
            pointer.current = null;
            if (selecting && start && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 6) {
              const found = renderer.current?.pick(event.clientX, event.clientY, radius);
              setPick(found);
              renderer.current?.highlight(found, radius);
            }
          }}>
          {selecting && brush && (
            <div className={`brush${brush.hit ? "" : " miss"}`} style={{ left: brush.x, top: brush.y, width: brush.r * 2, height: brush.r * 2 }} />
          )}
          {!ready && <div className="placeholder">{error ?? "Loading 3D preview…"}</div>}
        </div>
      </div>

      {ready && (
        <>
          <div className="row texture-modes">
            <button className={mode === "upscale" ? "primary" : ""} disabled={busy} onClick={() => switchMode("upscale")}>Upscale texture</button>
            <button className={mode === "refine" ? "primary" : ""} disabled={busy} onClick={() => switchMode("refine")}>Refine texture</button>
            {model.has_backup && <button disabled={busy} onClick={() => void restore()}>Restore original texture</button>}
          </div>

          {original && (
            <p className="texture-size">
              Current texture: <strong>{original.width}×{original.height}</strong> ({megapixels(original.width, original.height)} MP)
              {mode === "upscale" && (
                <>
                  {" → "}Result: <strong>{original.width * scale}×{original.height * scale}</strong> ({megapixels(original.width * scale, original.height * scale)} MP)
                </>
              )}
              {mode === "refine" && reviewing && <> · refined versions keep this size</>}
            </p>
          )}

          {mode === "upscale" && (
            <div className="row">
              <label>
                <span>Scale</span>
                <select value={scale} disabled={busy} onChange={(event) => setScale(Number(event.target.value) as 2 | 4)}>
                  <option value={2}>2×</option>
                  <option value={4}>4×</option>
                </select>
              </label>
              <label>
                <span>Upscale strength ({Math.round(strength * 100)}%)</span>
                <input type="range" min={0.2} max={1} step={0.05} value={strength} onChange={(event) => setStrength(Number(event.target.value))} />
              </label>
              <button className="primary" disabled={!upscalable || busy} onClick={() => void upscale()}>
                {busy ? "Working…" : reviewing ? "Regenerate upscale" : `Create ${scale}× upscale`}
              </button>
              {!upscalable && <span className="hint">{scale}× would exceed 8192 pixels; choose a smaller scale.</span>}
              {upscalable && original && original.width * scale * original.height * scale > 4096 * 4096 && (
                <span className="hint">Very large: the model file and GPU memory use grow a lot, and some GPUs cannot load it.</span>
              )}
            </div>
          )}

          {selecting && (
            <>
              <p className="hint">
                {base && base !== original ? "Refining the chosen version. " : ""}
                {pick ? "Area selected. Describe the change and generate three versions." : "Click the model where the texture should change."}
              </p>
              <div className="row">
                <label>
                  <span>Selection radius on the texture ({radius}px)</span>
                  <input type="range" min={32} max={256} step={16} value={radius} onChange={(event) => {
                    const value = Number(event.target.value);
                    setRadius(value);
                    cancelAnimationFrame(pending.current);
                    pending.current = requestAnimationFrame(() => renderer.current?.highlight(pick, value));
                  }} />
                </label>
                <label>
                  <span>Prompt</span>
                  <input value={prompt} maxLength={1500} placeholder="e.g. add a full grey beard" onChange={(event) => setPrompt(event.target.value)} />
                </label>
                <button className="primary" disabled={!pick || busy} onClick={() => void refine()}>{busy ? "Working…" : "Generate 3 versions"}</button>
                {base && base !== original && <button disabled={busy} onClick={reset}>Cancel</button>}
              </div>
            </>
          )}

          {reviewing && (
            <>
              <p className="texture-size">Showing: <strong>{versions[active]?.canvas.width}×{versions[active]?.canvas.height}</strong></p>
              <div className="row version-switch">
                {versions.map((version, index) => (
                  <button key={`${version.label}-${index}`} className={active === index ? "selected" : ""} disabled={busy}
                    onClick={() => show(version, index)}>{version.label}</button>
                ))}
              </div>
              <div className="row">
                <button className="primary" disabled={active === 0 || busy} onClick={accept}>Accept this version</button>
                {mode === "refine" && <button disabled={active === 0 || busy} onClick={refineAgain}>Refine this version again</button>}
                <button disabled={busy} onClick={reset}>Cancel</button>
              </div>
            </>
          )}
        </>
      )}
      <ErrorText error={error} />
    </section>
  );
}
