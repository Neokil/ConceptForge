import { useEffect, useState } from "react";
import { api, imageUrl } from "../api";
import type { GenerationConfig } from "../bindings/GenerationConfig";
import type { IterationDetails } from "../bindings/IterationDetails";
import type { Job } from "../bindings/Job";
import type { WorkflowDetails } from "../bindings/WorkflowDetails";
import { ConfigEditor } from "../components/ConfigEditor";
import { NextEntryButton } from "../components/NextEntryButton";
import { ErrorText, JobProgress, StatusBadge, action } from "../components/common";
import { useEvents, useLoader } from "../hooks";

export function EntryPage({ id }: { id: number }) {
  const { data, error: loadError, reload } = useLoader(() => api.entry(id), [id]);
  const [job, setJob] = useState<Job | null>(null);
  const [workflows, setWorkflows] = useState<WorkflowDetails[]>([]);
  const [llmModels, setLlmModels] = useState<string[]>([]);
  const [config, setConfig] = useState<GenerationConfig | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [feedback, setFeedback] = useState("");
  const [editing, setEditing] = useState<{ title: string; description: string; folder: string } | null>(null);
  const [showConfig, setShowConfig] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEvents((e) => e.entry_id === id, (e) => setJob(e.job), reload);
  useEffect(() => {
    api.workflows().then(setWorkflows, () => {});
    api.ollamaModels().then(setLlmModels, () => {});
  }, []);

  const latest = data?.iterations[data.iterations.length - 1];
  useEffect(() => {
    if (!data) return;
    setJob(data.job);
    setConfig(data.config);
  }, [data]);
  useEffect(() => {
    setSelected(new Set(latest?.images.filter((i) => i.selected).map((i) => i.variant)));
    setFeedback(latest?.review_feedback ?? "");
  }, [latest?.id, latest?.status]);

  if (!data || !config) return <ErrorText error={loadError} />;
  const { entry, concept } = data;
  const configDirty = JSON.stringify(config) !== JSON.stringify(data.config);
  const inReview = entry.status === "review" && latest?.status === "review";
  const locked = entry.status === "generating";

  const saveConfig = async () => {
    if (configDirty) await api.updateEntry(id, { overrides: config });
  };
  const saveReview = async () => {
    if (inReview && latest) await api.saveReview(latest.id, { selected: [...selected], feedback });
  };
  const generate = action(setError, async () => {
    await saveReview();
    await saveConfig();
    await api.generateEntry(id);
  }, reload);
  const accept = action(setError, async () => {
    await saveReview();
    await api.acceptEntry(id);
  }, reload);
  const saveEdit = action(setError, async () => {
    await api.updateEntry(id, { title: editing!.title, description: editing!.description, folder_name: editing!.folder });
    setEditing(null);
  }, reload);
  const remove = action(setError, async () => {
    if (!confirm(`Delete entry ${entry.number} "${entry.title}" with all images and its folder?`)) return;
    await api.deleteEntry(id);
    window.location.hash = `#/concepts/${concept.id}`;
  });
  const toggle = (variant: number) => {
    const next = new Set(selected);
    if (next.has(variant)) next.delete(variant);
    else next.add(variant);
    setSelected(next);
  };

  const history = data.iterations.slice(0, -1).reverse();

  return (
    <div>
      <p className="breadcrumb">
        <a href="#/">Concepts</a> / <a href={`#/concepts/${concept.id}`}>{concept.name}</a>
      </p>

      {editing ? (
        <div className="form-grid">
          <label className="wide">
            <span>Title</span>
            <input value={editing.title} onChange={(e) => setEditing({ ...editing, title: e.target.value })} />
          </label>
          <label className="wide">
            <span>Description</span>
            <textarea
              rows={4}
              value={editing.description}
              onChange={(e) => setEditing({ ...editing, description: e.target.value })}
            />
          </label>
          <label className="wide">
            <span>Folder name</span>
            <input value={editing.folder} onChange={(e) => setEditing({ ...editing, folder: e.target.value })} />
          </label>
          <div className="row wide">
            <button className="primary" onClick={saveEdit}>
              Save
            </button>
            <button onClick={() => setEditing(null)}>Cancel</button>
          </div>
        </div>
      ) : (
        <div className="header-row">
          <div>
            <h1>
              {entry.number}. {entry.title} <StatusBadge status={entry.status} />
            </h1>
            <p className="description">{entry.description}</p>
            <p className="hint">
              Folder: {concept.folder_name}/{entry.folder_name}
              {latest && ` · Iteration ${latest.number}`}
            </p>
          </div>
          <div className="row">
            <NextEntryButton conceptId={concept.id} entryId={id} />
            <button onClick={action(setError, () => api.openFolder(id))}>Open folder</button>
            <button
              disabled={locked}
              onClick={() => setEditing({ title: entry.title, description: entry.description, folder: entry.folder_name })}
            >
              Edit
            </button>
            <button className="danger" disabled={locked} onClick={remove}>
              Delete
            </button>
          </div>
        </div>
      )}

      <section>
        <h2 className="toggle" onClick={() => setShowConfig(!showConfig)}>
          {showConfig ? "▾" : "▸"} Generation settings{" "}
          {Object.keys(data.overrides).length > 0 && <span className="marker overridden">overrides set</span>}
          {configDirty && <span className="marker overridden">unsaved</span>}
        </h2>
        {showConfig && (
          <>
            <ConfigEditor
              value={config}
              onChange={setConfig}
              workflows={workflows}
              llmModels={llmModels}
              defaults={data.defaults}
            />
            <div className="row">
              <button disabled={!configDirty || locked} onClick={action(setError, saveConfig, reload)}>
                Save settings
              </button>
              <span className="hint">Saved settings apply to this and all future iterations of this entry.</span>
            </div>
          </>
        )}
      </section>

      <ErrorText error={error} />

      <section>
        {entry.status === "pending" && (
          <button className="primary" onClick={generate}>
            Generate
          </button>
        )}
        {entry.status === "generating" && <JobProgress job={job} />}
        {entry.status === "failed" && (
          <div>
            {job?.status === "cancelled" ? (
              <p className="hint">Generation cancelled. Images that were already generated are kept.</p>
            ) : (
              <p className="error">Generation failed: {latest?.error ?? job?.error}</p>
            )}
            <button className="primary" onClick={generate}>
              {job?.status === "cancelled" ? "Continue" : "Retry"}
            </button>
          </div>
        )}
        {entry.status === "accepted" && (
          <button onClick={action(setError, () => api.reopenEntry(id), reload)}>Reopen</button>
        )}
        {latest && (
          <IterationView
            iteration={latest}
            selectable={inReview}
            selected={inReview ? selected : undefined}
            onToggle={toggle}
          />
        )}
        {inReview && (
          <div className="review">
            <label>
              <span>Feedback (optional)</span>
              <textarea rows={3} value={feedback} onChange={(e) => setFeedback(e.target.value)} />
            </label>
            <div className="row">
              <button className="primary" onClick={generate}>
                Next iteration
              </button>
              <button onClick={accept}>Accept</button>
              <button onClick={action(setError, saveReview, reload)}>Save review</button>
              <span className="hint">{selected.size} selected</span>
            </div>
          </div>
        )}
      </section>

      {history.length > 0 && (
        <section>
          <h2>History</h2>
          {history.map((iteration) => (
            <details key={iteration.id}>
              <summary>
                Iteration {iteration.number} · {iteration.images.filter((i) => i.selected).length} selected
                {iteration.review_feedback && ` · “${iteration.review_feedback}”`}
              </summary>
              <IterationView iteration={iteration} />
            </details>
          ))}
        </section>
      )}
    </div>
  );
}

function IterationView({
  iteration,
  selectable,
  selected,
  onToggle,
}: {
  iteration: IterationDetails;
  selectable?: boolean;
  selected?: Set<number>;
  onToggle?: (variant: number) => void;
}) {
  const isSelected = (variant: number, stored: boolean) => (selected ? selected.has(variant) : stored);
  const c = iteration.configuration;
  return (
    <div className="iteration">
      <div className="gallery">
        {iteration.images.map((image) => (
          <figure
            key={image.id}
            className={`${isSelected(image.variant, image.selected) ? "selected" : ""} ${selectable ? "selectable" : ""}`}
            onClick={() => selectable && onToggle?.(image.variant)}
          >
            {image.status === "done" ? (
              <img src={imageUrl(image.id)} alt={`Variant ${image.variant}`} />
            ) : (
              <div className="placeholder">{image.status}</div>
            )}
            <figcaption>
              {image.variant} · seed {image.seed}{" "}
              {image.status === "done" && (
                <a href={imageUrl(image.id)} target="_blank" onClick={(e) => e.stopPropagation()}>
                  open
                </a>
              )}
            </figcaption>
          </figure>
        ))}
      </div>
      {iteration.positive_prompt && (
        <details>
          <summary>Prompt and configuration</summary>
          <p className="prompt">{iteration.positive_prompt}</p>
          {iteration.negative_prompt && <p className="prompt negative">Negative: {iteration.negative_prompt}</p>}
          {iteration.changes_made.length > 0 && (
            <ul>
              {iteration.changes_made.map((change, i) => (
                <li key={i}>{change}</li>
              ))}
            </ul>
          )}
          <p className="hint">
            {c.prompt_llm} · {c.workflow} · {Object.values(c.models).join(", ")} · {c.variants} variants
            {c.width && ` · ${c.width}×${c.height}`}
            {c.steps && ` · ${c.steps} steps`}
            {c.guidance != null && ` · guidance ${c.guidance}`}
          </p>
        </details>
      )}
      {iteration.review_feedback && !selectable && <p>Feedback: {iteration.review_feedback}</p>}
      {iteration.error && <p className="error">{iteration.error}</p>}
    </div>
  );
}
