import { useEffect, useState } from "react";
import { api, imageUrl } from "../api";
import type { GenerationConfig } from "../bindings/GenerationConfig";
import type { IterationDetails } from "../bindings/IterationDetails";
import type { Job } from "../bindings/Job";
import type { ModelQuality } from "../bindings/ModelQuality";
import type { RequiredAnimation } from "../bindings/RequiredAnimation";
import type { WorkflowDetails } from "../bindings/WorkflowDetails";
import { ConfigEditor } from "../components/ConfigEditor";
import { CharacterPipeline } from "../components/CharacterPipeline";
import { nextReviewEntry } from "../components/NextEntryButton";
import { ModelReviewPanel } from "../components/ModelReviewPanel";
import { CollectionDialog, type Step, StepTimeline } from "../components/StepTimeline";
import { ErrorText, JobProgress, StatusBadge, action } from "../components/common";
import { useEvents, useLoader } from "../hooks";

const qualityLabels: Record<ModelQuality, string> = {
  auto: "Auto by size",
  low: "Low",
  standard: "Standard",
  high: "High",
};

const objectSteps: Step[] = [
  { id: "images", label: "Images" },
  { id: "models", label: "3D model" },
];
const characterSteps: Step[] = [
  { id: "images", label: "Front reference" },
  { id: "rig", label: "Model & rig" },
  { id: "animations", label: "Animations" },
];

export function EntryPage({ id }: { id: number }) {
  const { data, error: loadError, reload } = useLoader(() => api.entry(id), [id]);
  const [job, setJob] = useState<Job | null>(null);
  const [workflows, setWorkflows] = useState<WorkflowDetails[]>([]);
  const [llmModels, setLlmModels] = useState<string[]>([]);
  const [config, setConfig] = useState<GenerationConfig | null>(null);
  const [modelQuality, setModelQuality] = useState<ModelQuality>("auto");
  const [savingQuality, setSavingQuality] = useState(false);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [feedback, setFeedback] = useState("");
  const [editing, setEditing] = useState<{
    title: string; description: string; folder: string; animations: RequiredAnimation[];
  } | null>(null);
  const [showConfig, setShowConfig] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [finished, setFinished] = useState(false);

  useEvents((e) => e.entry_id === id, (e) => setJob(e.job), reload);
  useEffect(() => {
    api.workflows().then(setWorkflows, () => {});
    api.ollamaModels().then(setLlmModels, () => {});
  }, []);
  useEffect(() => setFinished(false), [id]);

  const latest = data?.iterations[data.iterations.length - 1];
  useEffect(() => {
    if (!data) return;
    setJob(data.job);
    setConfig(data.config);
  }, [data]);
  const savedQuality = data?.entry.model_quality;
  useEffect(() => {
    if (savedQuality) setModelQuality(savedQuality);
  }, [id, savedQuality]);
  useEffect(() => {
    setSelected(new Set(latest?.images.filter((i) => i.selected).map((i) => i.variant)));
    setFeedback(latest?.review_feedback ?? "");
  }, [latest?.id, latest?.status]);

  if (!data || !config) return <ErrorText error={loadError} />;
  const { entry, concept } = data;
  const character = entry.entry_type === "character";
  const configDirty = JSON.stringify(config) !== JSON.stringify(data.config);
  const inReview = entry.status === "review" && latest?.status === "review";
  const generatingExtra = !!job?.idle_model_id && (job.status === "queued" || job.status === "running");
  const locked = entry.status === "generating" || generatingExtra;
  const generatingModels = entry.status === "generating" && job?.step === "models";
  const canReviewModels = entry.status === "model_review" || generatingModels || (entry.status === "failed" && job?.step === "models");

  // Which step of the process the entry is in.
  const steps = character ? characterSteps : objectSteps;
  const activeRig = data.character_outputs.find((output) => output.kind === "rig" && output.approved);
  const complete = entry.status === "accepted";
  const working = entry.status === "generating" || entry.status === "failed";
  const imageStep = entry.status === "pending" || entry.status === "review"
    || (working && (!job || job.step === "prompt" || job.step === "images" || job.step === "finalize"));
  const stepIndex = complete ? steps.length - 1 : imageStep ? 0 : character ? (activeRig ? 2 : 1) : 1;
  const step = steps[stepIndex].id;

  const advanceReview = async (modelsOnly = false) => {
    try {
      const { entries } = await api.concept(concept.id);
      if (window.location.hash !== `#/entries/${id}`) return;
      const { next } = nextReviewEntry(entries, id, modelsOnly);
      if (next) {
        window.location.hash = `#/entries/${next.id}`;
        return;
      }
      setFinished(true);
    } catch (error) {
      reload();
      throw error;
    }
    reload();
  };
  const canRevert = (index: number) => !locked && (index < stepIndex || (complete && index === stepIndex && !character));
  const goBack = async (index: number) => {
    const target = steps[index].label;
    if (!confirm(`Go back to “${target}”? Later results stay available until you approve this step again.`)) return;
    setError(null);
    try {
      if (index === 0) await api.reopenEntry(id);
      else if (character && activeRig) await api.approveCharacterOutput(activeRig.id, false);
      else await api.reopenModels(id);
      reload();
    } catch (failure) {
      setError((failure as Error).message);
    }
  };
  const saveConfig = async () => {
    if (configDirty) await api.updateEntry(id, { overrides: config });
  };
  const saveQuality = async (value: ModelQuality) => {
    setModelQuality(value);
    setSavingQuality(true);
    setError(null);
    try {
      await api.setModelQuality(id, value);
      reload();
    } catch (error) {
      setModelQuality(entry.model_quality);
      setError((error as Error).message);
    } finally {
      setSavingQuality(false);
    }
  };
  const saveReview = async () => {
    if (inReview && latest) await api.saveReview(latest.id, { selected: [...selected], feedback });
  };
  const saveAndAdvance = action(setError, async () => {
    await saveReview();
    await advanceReview();
  });
  const generate = action(setError, async () => {
    await saveReview();
    await saveConfig();
    await api.generateEntry(id);
    if (inReview) await advanceReview();
    else reload();
  });
  const accept = action(setError, async () => {
    if (!latest) return;
    if (!confirm(`Keep ${selected.size} selected images and delete all other variants and older iterations for this entry?`)) return;
    await api.acceptEntry(id, { iteration_id: latest.id, review: { selected: [...selected], feedback } });
    await advanceReview();
  });
  const saveEdit = action(setError, async () => {
    await api.updateEntry(id, {
      title: editing!.title, description: editing!.description, folder_name: editing!.folder,
      animations: character ? editing!.animations : undefined,
    });
    setEditing(null);
  }, reload);
  const remove = action(setError, async () => {
    if (!confirm(`Delete entry ${entry.number} "${entry.title}" with all images and its folder?`)) return;
    await api.deleteEntry(id);
    window.location.hash = `#/concepts/${concept.id}`;
  });
  const toggle = (variant: number) => {
    const next = new Set(character ? [] : selected);
    if (selected.has(variant)) next.delete(variant);
    else next.add(variant);
    setSelected(next);
  };

  const history = data.iterations.slice(0, -1).reverse();
  const failure = entry.status === "failed" && (
    <div className="failure">
      {job?.status === "cancelled" ? (
        <p className="hint">Generation cancelled. Completed outputs are kept.</p>
      ) : (
        <p className="error">{job?.step === "character" ? "Character generation" : job?.step === "models" ? "3D generation" : job?.step === "finalize" ? "Finalizing approval" : "Image generation"} failed: {job?.error ?? latest?.error}</p>
      )}
      <button className="primary" disabled={savingQuality} onClick={generate}>
        {job?.status === "cancelled" ? "Continue" : job?.step === "models" ? "Retry 3D models" : "Retry"}
      </button>
    </div>
  );
  const progress = (entry.status === "generating" || generatingExtra) && <JobProgress job={job} />;
  const approvedFront = latest?.images.find((image) => image.selected && image.status === "done");

  return (
    <div className="entry-page">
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
          {character && (
            <fieldset className="wide">
              <legend>Required animations</legend>
              {editing.animations.map((animation, index) => {
                const update = (changes: Partial<RequiredAnimation>) => setEditing({
                  ...editing,
                  animations: editing.animations.map((item, i) => i === index ? { ...item, ...changes } : item),
                });
                return (
                  <div className="form-grid" key={index}>
                    <label>
                      <span>Animation name</span>
                      <input value={animation.name} onChange={(event) => update({ name: event.target.value })} />
                    </label>
                    <label>
                      <span>Animation prompt</span>
                      <textarea rows={2} value={animation.prompt} onChange={(event) => update({ prompt: event.target.value })} />
                    </label>
                    <div className="wide">
                      <button onClick={() => setEditing({ ...editing, animations: editing.animations.filter((_, i) => i !== index) })}>
                        Remove animation {index + 1}
                      </button>
                    </div>
                  </div>
                );
              })}
              <button onClick={() => setEditing({ ...editing, animations: [...editing.animations, { name: "", prompt: "" }] })}>
                Add animation
              </button>
            </fieldset>
          )}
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
          </div>
          <div className="row">
            <button onClick={action(setError, () => api.openFolder(id))}>Open folder</button>
            <button
              disabled={locked}
              onClick={() => setEditing({ title: entry.title, description: entry.description, folder: entry.folder_name, animations: entry.animations })}
            >
              Edit
            </button>
            <button className="danger" disabled={locked} onClick={remove}>
              Delete
            </button>
          </div>
        </div>
      )}

      <StepTimeline steps={steps} current={stepIndex} complete={complete} busy={locked}
        canRevert={canRevert} onRevert={(index) => void goBack(index)} />

      <ErrorText error={error} />

      <div className="step-view" key={`${id}-${step}`}>
        {step === "images" && (
          <>
            <section>
              {entry.status === "pending" && (
                <button className="primary" onClick={generate}>
                  {character ? "Generate front reference" : "Generate"}
                </button>
              )}
              {progress}
              {failure}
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
                    <button className="primary" disabled={savingQuality || (character && selected.size !== 1)} onClick={accept}>
                      {character ? "Approve front reference" : "Accept selected"}
                    </button>
                    <button onClick={generate}>Next iteration</button>
                    <button onClick={saveAndAdvance}>Save review</button>
                    <span className="hint">{selected.size} selected</span>
                  </div>
                  <p className="hint">{character
                    ? "Select one straight-on, full-body A-pose image. Approving it starts modeling and rigging."
                    : "Approving images starts 3D model generation once the whole collection's images are reviewed."}</p>
                </div>
              )}
            </section>
            <section>
              <h2 className="toggle" onClick={() => setShowConfig(!showConfig)}>
                {showConfig ? "▾" : "▸"} Generation settings{" "}
                {Object.keys(data.overrides).length > 0 && <span className="marker overridden">overrides set</span>}
                {configDirty && <span className="marker overridden">unsaved</span>}
              </h2>
              {showConfig && (
                <>
                  <ConfigEditor value={config} onChange={setConfig} workflows={workflows} llmModels={llmModels} defaults={data.defaults} />
                  <div className="row">
                    <button disabled={!configDirty || locked} onClick={action(setError, saveConfig, reload)}>
                      Save settings
                    </button>
                    <span className="hint">Saved settings apply to this and all future iterations of this entry.</span>
                  </div>
                </>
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
          </>
        )}

        {step === "models" && (
          <>
            <section>
              <div className="row">
                <label>
                  <span>3D model quality</span>
                  <select value={modelQuality} disabled={savingQuality}
                    onChange={(event) => void saveQuality(event.target.value as ModelQuality)}>
                    <option value="auto">{qualityLabels.auto} ({qualityLabels[data.automatic_model_quality]})</option>
                    <option value="low">Low · 5k triangles, 1K texture</option>
                    <option value="standard">Standard · 20k triangles, 1K texture</option>
                    <option value="high">High · 50k triangles, 2K texture</option>
                  </select>
                </label>
                <span className="hint">Applies to new 3D runs.</span>
              </div>
              {progress}
              {failure}
              {entry.status === "images_accepted" && (
                <p className="hint">3D generation starts when the other entries in this collection finish image review.</p>
              )}
            </section>
            {latest && (canReviewModels || latest.models.length > 0 || latest.images.some((image) => image.models_discarded)) && (
              <ModelReviewPanel key={latest.id} iteration={latest} reload={reload}
                generatingModels={generatingModels} savingQuality={savingQuality} nextEntry={() => advanceReview(true)}
                canReview={canReviewModels} />
            )}
          </>
        )}

        {(step === "rig" || step === "animations") && (
          <>
            {approvedFront && (
              <img className="front-thumb" src={imageUrl(approvedFront.id)} alt="Approved front reference" />
            )}
            {progress}
            {failure}
            <CharacterPipeline key={`${entry.id}-${latest?.id ?? ""}-${step}`} entryId={entry.id} savedMode={entry.character_model_mode}
              stage={step === "animations" ? "animations" : "rig"} locked={locked && step !== "animations"} outputs={data.character_outputs}
              animations={entry.animations} reload={reload} advance={() => advanceReview()} />
          </>
        )}
      </div>

      {finished && <CollectionDialog conceptId={concept.id} conceptName={concept.name} onClose={() => setFinished(false)} />}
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
