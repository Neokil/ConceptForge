import { useEffect, useState } from "react";
import { api } from "../api";
import type { TexturePick } from "../modelPreview";
import { ErrorText } from "./common";

type Size = { width: number; height: number };
const sizeOf = (image: CanvasImageSource): Size => {
  const source = image as unknown as Size;
  return { width: source.width, height: source.height };
};

function canvas(width: number, height: number) {
  const element = document.createElement("canvas");
  element.width = width;
  element.height = height;
  return element;
}

const toBlob = (element: HTMLCanvasElement) =>
  new Promise<Blob>((resolve, reject) => element.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("Could not encode the texture"))), "image/png"));

const loadImage = (url: string) =>
  new Promise<HTMLImageElement>((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("Could not read the generated image"));
    image.src = url;
  });

/** The square atlas region around the picked point, its circle, and masks for Flux and for compositing. */
function region(pick: TexturePick, radius: number) {
  const { width, height } = sizeOf(pick.image);
  const side = Math.min(Math.ceil((radius * 2) / 16) * 16, Math.floor(Math.min(width, height, 1024) / 16) * 16);
  const cx = pick.u * width;
  const cy = pick.v * height;
  const x = Math.round(Math.min(Math.max(cx - side / 2, 0), width - side));
  const y = Math.round(Math.min(Math.max(cy - side / 2, 0), height - side));
  const center = { x: cx - x, y: cy - y };
  const r = Math.min(radius, side / 2);

  const crop = canvas(side, side);
  crop.getContext("2d")!.drawImage(pick.image, x, y, side, side, 0, 0, side, side);

  const feather = (inner: string, outer: string, background?: string) => {
    const mask = canvas(side, side);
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
  // Flux receives a black and white mask; compositing uses a feathered alpha mask.
  return { x, y, side, crop, flux: feather("#fff", "#000", "#000"), alpha: feather("rgba(255,255,255,1)", "rgba(255,255,255,0)"), width, height };
}

export function TextureEditor({ outputId, filename, pick, disabled, reload }: {
  outputId: number;
  filename: string;
  pick: TexturePick | undefined;
  disabled: boolean;
  reload: () => void;
}) {
  const [radius, setRadius] = useState(96);
  const [prompt, setPrompt] = useState("");
  const [alternatives, setAlternatives] = useState<string[]>([]);
  const [chosen, setChosen] = useState<number>();
  const [upscale, setUpscale] = useState<string>();
  const [strength, setStrength] = useState(0.55);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setAlternatives([]);
    setChosen(undefined);
    setUpscale(undefined);
  }, [pick, filename]);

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

  const refine = () => pick && run(async () => {
    const area = region(pick, radius);
    const form = new FormData();
    form.set("image", await toBlob(area.crop), "crop.png");
    form.set("mask", await toBlob(area.flux), "mask.png");
    form.set("prompt", prompt);
    const result = await api.refineTexture(outputId, form);
    setAlternatives(result.images.map((image) => `data:image/png;base64,${image}`));
    setChosen(undefined);
  });

  const atlas = (pick: TexturePick) => {
    const { width, height } = sizeOf(pick.image);
    const result = canvas(width, height);
    result.getContext("2d")!.drawImage(pick.image, 0, 0);
    return result;
  };

  const save = async (texture: HTMLCanvasElement, imageIndex: number) => {
    const form = new FormData();
    form.set("image", await toBlob(texture), "texture.png");
    form.set("image_index", String(imageIndex));
    form.set("revision", filename);
    await api.applyTexture(outputId, form);
    setAlternatives([]);
    setUpscale(undefined);
    reload();
  };

  const applyRefinement = () => pick && chosen !== undefined && run(async () => {
    const area = region(pick, radius);
    const patch = canvas(area.side, area.side);
    const context = patch.getContext("2d")!;
    context.drawImage(await loadImage(alternatives[chosen]), 0, 0, area.side, area.side);
    context.globalCompositeOperation = "destination-in";
    context.drawImage(area.alpha, 0, 0);
    const texture = atlas(pick);
    texture.getContext("2d")!.drawImage(patch, area.x, area.y);
    await save(texture, pick.imageIndex);
  });

  const makeUpscale = () => pick && run(async () => {
    const form = new FormData();
    form.set("image", await toBlob(atlas(pick)), "texture.png");
    form.set("strength", String(strength));
    const result = await api.upscaleTexture(outputId, form);
    setUpscale(`data:image/png;base64,${result.images[0]}`);
  });

  const applyUpscale = () => pick && upscale && run(async () => {
    const image = await loadImage(upscale);
    const texture = canvas(image.width, image.height);
    texture.getContext("2d")!.drawImage(image, 0, 0);
    await save(texture, pick.imageIndex);
  });

  const upscalable = pick && Math.max(sizeOf(pick.image).width, sizeOf(pick.image).height) <= 2048;

  return (
    <div className="texture-editor">
      <h3>Refine texture</h3>
      {!pick && <p className="hint">Turn on “Select texture area”, then click the model where detail is missing.</p>}
      <div className="row">
        <label>
          <span>Circle radius on the texture atlas ({radius}px)</span>
          <input type="range" min={32} max={256} step={16} value={radius} onChange={(event) => setRadius(Number(event.target.value))} />
        </label>
        <label>
          <span>Optional prompt</span>
          <input value={prompt} maxLength={1500} placeholder="e.g. detailed eyes, brass nameplate with legible letters" onChange={(event) => setPrompt(event.target.value)} />
        </label>
        <button className="primary" disabled={!pick || busy || disabled} onClick={() => void refine()}>
          {busy ? "Working…" : alternatives.length ? "Regenerate alternatives" : "Generate alternatives"}
        </button>
      </div>
      {alternatives.length > 0 && (
        <>
          <div className="texture-alternatives">
            {alternatives.map((source, index) => (
              <button key={source.slice(-40) + index} className={chosen === index ? "selected" : ""} onClick={() => setChosen(index)}>
                <img src={source} alt={`Alternative ${index + 1}`} />
              </button>
            ))}
          </div>
          <button disabled={chosen === undefined || busy || disabled} onClick={() => void applyRefinement()}>Apply selected area</button>
        </>
      )}
      <h3>Upscale texture</h3>
      <div className="row">
        <label>
          <span>Upscale strength ({Math.round(strength * 100)}%)</span>
          <input type="range" min={0.2} max={1} step={0.05} value={strength} onChange={(event) => setStrength(Number(event.target.value))} />
        </label>
        <button disabled={!upscalable || busy || disabled} onClick={() => void makeUpscale()}>{upscale ? "Regenerate upscale" : "Preview 2× upscale"}</button>
        {upscale && <button className="primary" disabled={busy || disabled} onClick={() => void applyUpscale()}>Apply upscale</button>}
      </div>
      {pick && !upscalable && <p className="hint">This texture is already larger than 2048 pixels.</p>}
      {upscale && <img className="texture-upscale" src={upscale} alt="Upscaled texture preview" />}
      <ErrorText error={error} />
    </div>
  );
}
