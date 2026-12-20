import { useCallback, useEffect, useRef, useState } from "react";
import { api, imageUrl, modelUrl } from "../api";
import type { Image } from "../bindings/Image";
import type { IterationDetails } from "../bindings/IterationDetails";
import type { ModelRevision } from "../bindings/ModelRevision";
import type { createModelComparison } from "../modelPreview";
import { ErrorText, action } from "./common";

type Comparison = ReturnType<typeof createModelComparison>;
const groundFeedback = "Remove all ground, flooring, terrain, staging bases and cast shadows. Keep the asset's own structural supports and show empty background below its silhouette.";

export function ModelReviewPanel({
  iteration, canReview, generatingModels, savingQuality, nextEntry, reload,
}: {
  iteration: IterationDetails; canReview: boolean; generatingModels: boolean;
  savingQuality: boolean;
  nextEntry: () => Promise<void>; reload: () => void;
}) {
  const [imageId, setImageId] = useState<number>();
  const section = useRef<HTMLElement>(null);
  const groups = iteration.images.filter((image) => image.selected).map((image) => {
    const revisions = iteration.models.filter((model) => model.image_id === image.id);
    const completed = revisions.filter((model) => model.filename);
    const approved = completed.some((model) => model.approved);
    const latestRegular = revisions.find((model) => !model.idle);
    return {
      image, completed, approved,
      ready: canReview && !approved && completed.length > 0 && (!generatingModels || !!latestRegular?.filename),
    };
  });
  const current = groups.find(({ image }) => image.id === imageId)
    ?? groups.find((group) => group.ready) ?? groups[0];
  if (!current) return null;

  const advance = async () => {
    const other = groups.filter((group) => group.ready && group.image.id !== current.image.id);
    const next = other.find((group) => group.image.variant > current.image.variant) ?? other[0];
    if (next) {
      setImageId(next.image.id);
      reload();
      section.current?.scrollIntoView({ block: "start" });
    } else {
      await nextEntry();
    }
  };

  return (
    <section className="model-review" ref={section}>
      <h2>3D models</h2>
      <div className="row">
        <label>
          <span>Selected image</span>
          <select value={current.image.id} onChange={(event) => setImageId(Number(event.target.value))}>
            {groups.map(({ image, approved }) => (
              <option key={image.id} value={image.id}>
                Variant {image.variant}{approved ? " · approved" : ""}
              </option>
            ))}
          </select>
        </label>
        <a href={imageUrl(current.image.id)} target="_blank" rel="noreferrer">Open selected image</a>
      </div>
      <ModelReviewGroup key={current.image.id} image={current.image} models={current.completed}
        canReview={current.ready} canRegenerate={!generatingModels} savingQuality={savingQuality} advance={advance} />
    </section>
  );
}

function ModelReviewGroup({ image, models, canReview, canRegenerate, savingQuality, advance }: {
  image: Image; models: ModelRevision[]; canReview: boolean; canRegenerate: boolean;
  savingQuality: boolean;
  advance: () => Promise<void>;
}) {
  const gallery = useRef<HTMLDivElement>(null);
  const [comparison, setComparison] = useState<Comparison>();
  const [viewerError, setViewerError] = useState<string | null>(null);
  const [texturedModels, setTexturedModels] = useState<Set<number>>(new Set());
  const [textured, setTextured] = useState(true);
  const [selected, setSelected] = useState(() => new Set(models.filter((model) => model.review_selected).map((model) => model.id)));
  const [feedback, setFeedback] = useState(image.model_review_feedback ?? "");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    let renderer: Comparison | undefined;
    import("../modelPreview").then(({ createModelComparison }) => {
      if (!active || !gallery.current) return;
      renderer = createModelComparison(gallery.current);
      setComparison(renderer);
    }).catch(() => {
      if (active) setViewerError("The 3D viewer could not load. The GLBs are still available to download.");
    });
    return () => {
      active = false;
      renderer?.dispose();
    };
  }, []);

  const reportTexture = useCallback((id: number, hasTexture: boolean) => {
    if (hasTexture) setTexturedModels((previous) => new Set(previous).add(id));
  }, []);
  const marked = models.filter((model) => selected.has(model.id));
  const baseline = marked[0] ?? models[0];
  const toggle = (id: number) => {
    if (!canReview || busy) return;
    setSelected((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };
  const saveAndAdvance = (request?: () => Promise<unknown>) => action(setError, async () => {
    setBusy(true);
    try {
      await api.saveModelReview(image.id, { model_ids: marked.map((model) => model.id), feedback });
      await request?.();
      await advance();
    } finally {
      setBusy(false);
    }
  });

  return (
    <>
      {models.length > 0 && (
        <div className="row model-view-controls">
          <button disabled={!comparison} onClick={() => comparison?.rotateQuarterTurn()}>Rotate all 90°</button>
          <button disabled={!comparison} onClick={() => comparison?.resetCamera()}>Reset view</button>
          {models.some((model) => texturedModels.has(model.id)) && (
            <label className="filter-toggle">
              <input type="checkbox" checked={textured} onChange={(event) => {
                setTextured(event.target.checked);
                comparison?.setTextured(event.target.checked);
              }} />
              Show textures
            </label>
          )}
          <span className="hint">Rotate, pan, or zoom any preview to move them all.</span>
        </div>
      )}
      <ErrorText error={viewerError} />
      <div className="gallery model-gallery" ref={gallery}>
        {models.map((model) => (
          <ModelCard key={model.id} model={model} comparison={comparison}
            selectable={canReview && !busy} selected={canReview && selected.has(model.id)}
            toggle={() => toggle(model.id)} reportTexture={reportTexture} />
        ))}
      </div>
      {models.length === 0 && <p className="hint">A model for this image is not ready yet.</p>}
      {canReview && baseline && (
        <div className="review">
          <label>
            <span>Model comment (optional)</span>
            <textarea value={feedback} maxLength={4000 - groundFeedback.length - 1} rows={3}
              onChange={(event) => setFeedback(event.target.value)} />
          </label>
          <div className="row">
            <button className="primary" disabled={busy || marked.length === 0}
              onClick={saveAndAdvance(() => api.approveModels(image.id, { model_ids: marked.map((model) => model.id) }))}>
              Approve selected
            </button>
            <button disabled={busy || !canRegenerate || savingQuality}
              onClick={saveAndAdvance(() => api.regenerateModel(baseline.id, { feedback }))}>Regenerate</button>
            <button disabled={busy || !canRegenerate || savingQuality} onClick={saveAndAdvance(() => api.regenerateModel(baseline.id, {
              feedback: `${groundFeedback} ${feedback.trim()}`.trim(),
            }))}>Regenerate without ground</button>
            <button disabled={busy} onClick={saveAndAdvance()}>Save comment</button>
            <span className="hint">{marked.length} selected</span>
          </div>
          <p className="hint">
            {canRegenerate
              ? `Regeneration uses version ${baseline.number} as its starting point. Add a comment to generate a revised reference.`
              : "You can approve or save a comment while another version is generating for this entry."}
          </p>
        </div>
      )}
      {!canReview && image.model_review_feedback && <p>Model comment: {image.model_review_feedback}</p>}
      <ErrorText error={error} />
    </>
  );
}

function ModelCard({ model, comparison, selected, selectable, toggle, reportTexture }: {
  model: ModelRevision; comparison: Comparison | undefined; selected: boolean; selectable: boolean;
  toggle: () => void; reportTexture: (id: number, hasTexture: boolean) => void;
}) {
  const viewport = useRef<HTMLDivElement>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const [status, setStatus] = useState<"loading" | "ready" | "error">("loading");
  useEffect(() => {
    if (!viewport.current || !comparison) return;
    return comparison.add(viewport.current, modelUrl(model.id), (available) => {
      setStatus("ready");
      reportTexture(model.id, available);
    }, () => setStatus("error"));
  }, [comparison, model.id, reportTexture]);

  return (
    <figure className={selected || model.approved ? "selected" : undefined}>
      <div className="model-viewport" ref={viewport} tabIndex={0} aria-label={`3D preview, version ${model.number}`}
        onPointerDownCapture={(event) => { pointer.current = { x: event.clientX, y: event.clientY }; }}
        onClick={(event) => {
          const start = pointer.current;
          pointer.current = null;
          if (start && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 6) toggle();
        }}>
        {status !== "ready" && <div className="placeholder">{status === "loading" ? "Loading 3D preview…" : "Preview unavailable"}</div>}
      </div>
      <figcaption>
        {selectable ? (
          <label className="filter-toggle">
            <input type="checkbox" checked={selected} onChange={toggle} />
            Version {model.number}
          </label>
        ) : <span>Version {model.number}{model.approved ? " · approved" : ""}</span>}
        {model.model_quality && <p className="hint">3D quality: {model.model_quality}</p>}
        <div className="row">
          <a href={modelUrl(model.id)} download={model.filename ?? undefined}>Download GLB</a>
          {model.reference_filename && (
            <a href={`${modelUrl(model.id)}/reference`} target="_blank" rel="noreferrer">Revised reference</a>
          )}
        </div>
        {model.feedback && <p className="hint">Generation feedback: {model.feedback}</p>}
      </figcaption>
    </figure>
  );
}
