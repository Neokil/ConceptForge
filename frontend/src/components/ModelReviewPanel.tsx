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
  const gallery = useRef<HTMLDivElement>(null);
  const [comparison, setComparison] = useState<Comparison>();
  const [viewerError, setViewerError] = useState<string | null>(null);
  const [hasTextures, setHasTextures] = useState(false);
  const [textured, setTextured] = useState(true);
  const groups = iteration.images.filter((image) => image.selected).map((image) => {
    const revisions = iteration.models.filter((model) => model.image_id === image.id);
    const completed = revisions.filter((model) => model.filename);
    const approved = completed.some((model) => model.approved);
    const latestRegular = revisions.find((model) => !model.idle);
    return {
      image, completed, approved, idle: !!latestRegular?.filename,
      ready: canReview && !approved && !image.models_discarded && (!generatingModels || !!latestRegular?.filename),
    };
  });
  const hasModels = groups.some(({ image, completed }) => !image.models_discarded && completed.length > 0);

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

  const reportTexture = useCallback((available: boolean) => {
    if (available) setHasTextures(true);
  }, []);
  if (groups.length === 0) return null;

  const advance = async (current: Image) => {
    const other = groups.filter((group) => group.ready && group.image.id !== current.id);
    const next = other.find((group) => group.image.variant > current.variant) ?? other[0];
    if (next) {
      reload();
      document.getElementById(`model-variant-${next.image.id}`)?.scrollIntoView({ block: "nearest" });
    } else {
      await nextEntry();
    }
  };

  const renderGroup = ({ image, completed, approved, ready, idle }: (typeof groups)[number]) => (
    <div className="card" id={`model-variant-${image.id}`} key={image.id}>
      <h3>Image {image.variant}</h3>
      <div className="row">
        <a href={imageUrl(image.id)} target="_blank" rel="noreferrer">Open source image</a>
        {approved && <span className="badge badge-accepted">Approved</span>}
        {image.models_discarded && <span className="badge badge-pending">Models discarded</span>}
      </div>
      {!image.models_discarded && (
        <ModelReviewGroup image={image} models={completed} comparison={comparison} reportTexture={reportTexture}
          canReview={ready} canRegenerate={idle} savingQuality={savingQuality} advance={() => advance(image)} />
      )}
    </div>
  );
  const resolved = groups.filter(({ approved, image }) => approved || image.models_discarded);
  const open = groups.filter((group) => !resolved.includes(group));

  return (
    <section className="model-review">
      <h2>3D models</h2>
      {hasModels && (
        <div className="row model-view-controls">
          <button disabled={!comparison} onClick={() => comparison?.rotateQuarterTurn()}>Rotate all 90°</button>
          <button disabled={!comparison} onClick={() => comparison?.resetCamera()}>Reset view</button>
          {hasTextures && (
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
      <div className="gallery model-gallery model-variants" ref={gallery}>
        {open.map(renderGroup)}
        {resolved.length > 0 && (
          <details className="resolved-variants">
            <summary>Approved or discarded images ({resolved.length})</summary>
            <div className="gallery model-variants">{resolved.map(renderGroup)}</div>
          </details>
        )}
      </div>
    </section>
  );
}

function ModelReviewGroup({ image, models, comparison, reportTexture, canReview, canRegenerate, savingQuality, advance }: {
  image: Image; models: ModelRevision[]; canReview: boolean; canRegenerate: boolean;
  comparison: Comparison | undefined;
  reportTexture: (available: boolean) => void;
  savingQuality: boolean;
  advance: () => Promise<void>;
}) {
  const [selected, setSelected] = useState(() => models.find((model) => model.review_selected)?.id);
  const [feedback, setFeedback] = useState(image.model_review_feedback ?? "");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const marked = models.length === 1 ? models[0] : models.find((model) => model.id === selected);
  const baseline = marked ?? models[0];
  const toggle = (id: number) => {
    if (!canReview || busy) return;
    setSelected(id);
  };
  const saveAndAdvance = (request?: () => Promise<unknown>) => action(setError, async () => {
    setBusy(true);
    try {
      await api.saveModelReview(image.id, { model_ids: marked ? [marked.id] : [], feedback });
      await request?.();
      await advance();
    } finally {
      setBusy(false);
    }
  });
  const discard = action(setError, async () => {
    if (!confirm(`Discard all models for image ${image.variant}? The source image and files will be kept, and this image won't generate more models.`)) return;
    setBusy(true);
    try {
      await api.discardModels(image.id);
      await advance();
    } finally {
      setBusy(false);
    }
  });

  return (
    <>
      <div className="gallery model-versions">
        {models.map((model) => (
          <ModelCard key={model.id} model={model} comparison={comparison}
            selectable={canReview && !busy && models.length > 1} selected={canReview && marked?.id === model.id}
            toggle={() => toggle(model.id)} reportTexture={reportTexture} />
        ))}
      </div>
      {models.length === 0 && <p className="hint">A model for this image is not ready yet.</p>}
      {canReview && (
        <div className="review">
          {baseline && <label>
            <span>Model comment (optional)</span>
            <textarea value={feedback} maxLength={4000 - groundFeedback.length - 1} rows={3}
              onChange={(event) => setFeedback(event.target.value)} />
          </label>}
          <div className="row">
            {baseline && <button className="primary" disabled={busy || !marked}
              onClick={saveAndAdvance(() => api.approveModels(image.id, { model_ids: [marked!.id] }))}>
              {models.length === 1 ? "Approve model" : "Approve selected"}
            </button>}
            <button disabled={busy} onClick={discard}>Discard models for this image</button>
          </div>
          {baseline && (
            <>
              <div className="row">
                <button disabled={busy || !canRegenerate || savingQuality}
                  onClick={saveAndAdvance(() => api.regenerateModel(baseline.id, { feedback }))}>Regenerate</button>
                <button disabled={busy || !canRegenerate || savingQuality} onClick={saveAndAdvance(() => api.regenerateModel(baseline.id, {
                  feedback: `${groundFeedback} ${feedback.trim()}`.trim(),
                }))}>Regenerate without ground</button>
                <button disabled={busy} onClick={saveAndAdvance()}>Save comment</button>
              </div>
              <p className="hint">
                {canRegenerate
                  ? `Regeneration starts from version ${baseline.number}. Add a comment to generate a revised reference.`
                  : "You can review this image while another model is generating."}
              </p>
            </>
          )}
        </div>
      )}
      {!canReview && image.model_review_feedback && <p>Model comment: {image.model_review_feedback}</p>}
      <ErrorText error={error} />
    </>
  );
}

function ModelCard({ model, comparison, selected, selectable, toggle, reportTexture }: {
  model: ModelRevision; comparison: Comparison | undefined; selected: boolean; selectable: boolean;
  toggle: () => void; reportTexture: (hasTexture: boolean) => void;
}) {
  const viewport = useRef<HTMLDivElement>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const [status, setStatus] = useState<"loading" | "ready" | "error">("loading");
  useEffect(() => {
    if (!viewport.current || !comparison) return;
    return comparison.add(viewport.current, modelUrl(model.id), (available) => {
      setStatus("ready");
      reportTexture(available);
    }, () => setStatus("error"));
  }, [comparison, model.id, reportTexture]);

  return (
    <figure className={selected || model.approved ? "selected" : undefined}>
      <div className="model-viewport" ref={viewport} tabIndex={0} aria-label={`3D preview, version ${model.number}`}
        onPointerDownCapture={(event) => { pointer.current = { x: event.clientX, y: event.clientY }; }}
        onClick={(event) => {
          const start = pointer.current;
          pointer.current = null;
          if (selectable && start && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 6) toggle();
        }}>
        {status !== "ready" && <div className="placeholder">{status === "loading" ? "Loading 3D preview…" : "Preview unavailable"}</div>}
      </div>
      <figcaption>
        {selectable ? (
          <label className="filter-toggle">
            <input type="radio" name={`model-version-${model.image_id}`} checked={selected} onChange={toggle} />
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
