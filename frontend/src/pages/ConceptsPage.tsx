import { useEffect, useState } from "react";
import { api } from "../api";
import type { GenerateResult } from "../bindings/GenerateResult";
import type { ImportResult } from "../bindings/ImportResult";
import type { StatusCounts } from "../bindings/StatusCounts";
import { ErrorText } from "../components/common";
import { useEvents, useLoader } from "../hooks";

const conceptStatuses = {
  pending: { label: "Pending", description: "Waiting to start or move to the next step." },
  generating: { label: "Running", description: "Generation is queued or in progress." },
  review: { label: "Waiting for review", description: "Images or 3D results need review." },
  accepted: { label: "Done", description: "Every entry is complete." },
  failed: { label: "Error", description: "At least one entry has a failed job." },
};

function conceptStatus(counts: StatusCounts) {
  if (counts.failed > 0 || counts.failed_clips > 0) return "failed";
  if (counts.generating > 0) return "generating";
  if (counts.review + counts.model_review > 0) return "review";
  if (counts.total > 0 && counts.accepted === counts.total) return "accepted";
  return "pending";
}

export function ConceptsPage() {
  const { data: concepts, error: loadError, reload } = useLoader(api.concepts, []);
  useEvents(() => true, () => {}, reload);
  const [file, setFile] = useState<File | null>(null);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [restarting, setRestarting] = useState(false);
  const [restartResult, setRestartResult] = useState<GenerateResult | null>(null);
  const [restartError, setRestartError] = useState<string | null>(null);
  const [idleQueue, setIdleQueue] = useState<boolean | null>(null);
  const [savingIdleQueue, setSavingIdleQueue] = useState(false);
  const [idleQueueError, setIdleQueueError] = useState<string | null>(null);
  const [hideDone, setHideDone] = useState(() => localStorage.getItem("conceptforge.hideDone") === "true");
  const visible = concepts?.filter(({ counts }) => !hideDone || conceptStatus(counts) !== "accepted");

  useEffect(() => {
    api.settings().then((settings) => setIdleQueue(settings.idle_model_variants),
      (error: Error) => setIdleQueueError(error.message));
  }, []);

  const toggleIdleQueue = async (enabled: boolean) => {
    setSavingIdleQueue(true);
    setIdleQueueError(null);
    try {
      setIdleQueue(await api.setIdleModelVariants(enabled));
    } catch (error) {
      setIdleQueueError((error as Error).message);
    } finally {
      setSavingIdleQueue(false);
    }
  };

  const restartFailed = async () => {
    setRestarting(true);
    setRestartResult(null);
    setRestartError(null);
    try {
      setRestartResult(await api.retryFailedJobs());
    } catch (error) {
      setRestartError((error as Error).message);
    } finally {
      reload();
      setRestarting(false);
    }
  };

  const importCsv = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!file) return;
    setError(null);
    try {
      const imported = await api.importConcept(file, name);
      setResult(imported);
      setFile(null);
      setName("");
      (e.target as HTMLFormElement).reset();
      reload();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <div className="concepts-page">
      <div className="header-row">
        <h1>Concepts</h1>
        <div className="row">
          <button onClick={restartFailed} disabled={restarting || !concepts?.some(({ counts }) => counts.failed > 0 || counts.failed_clips > 0)}>
            {restarting ? "Restarting failed jobs…" : "Restart all failed jobs"}
          </button>
          <label className="filter-toggle" title="Queue extra 3D variants when no other jobs are waiting">
            <input type="checkbox" checked={idleQueue ?? false} disabled={idleQueue === null || savingIdleQueue}
              onChange={(event) => void toggleIdleQueue(event.target.checked)} />
            Idle model queue
          </label>
          <label className="filter-toggle">
            <input type="checkbox" checked={hideDone} onChange={(e) => {
              setHideDone(e.target.checked);
              localStorage.setItem("conceptforge.hideDone", String(e.target.checked));
            }} />
            Hide done concepts
          </label>
        </div>
      </div>
      <ErrorText error={loadError} />
      <ErrorText error={restartError} />
      <ErrorText error={idleQueueError} />
      {restartResult && (
        <div className="notice" role="status">
          {restartResult.started > 0
            ? `Queued ${restartResult.started} failed ${restartResult.started === 1 ? "job" : "jobs"} to retry.`
            : restartResult.errors.length === 0 ? "No failed jobs to restart." : "No jobs could be restarted."}
          {restartResult.errors.length > 0 && (
            <ul className="error">{restartResult.errors.map((error, index) => <li key={index}>{error}</li>)}</ul>
          )}
        </div>
      )}
      {concepts?.length === 0 && <p className="hint">No concepts yet. Import a CSV to start.</p>}
      {!!concepts?.length && visible?.length === 0 && <p className="hint">All concepts are done and hidden.</p>}
      <div className="cards">
        {visible?.map(({ concept, counts }) => {
          const status = conceptStatus(counts);
          return (
            <a key={concept.id} className={`card card-${status}`} href={`#/concepts/${concept.id}`}>
              <h3>{concept.name}</h3>
              <span className={`badge badge-${status}`}>{conceptStatuses[status].label}</span>
              <div className="progress small">
                <div className="progress-bar" style={{ width: `${(counts.accepted / Math.max(counts.total, 1)) * 100}%` }} />
              </div>
              <p>
                {counts.accepted}/{counts.total} done
                {counts.review > 0 && ` · ${counts.review} in image review`}
                {counts.images_accepted > 0 && ` · ${counts.images_accepted} with images accepted`}
                {counts.model_review > 0 && ` · ${counts.model_review} in 3D review`}
                {counts.generating > 0 && ` · ${counts.generating} generating`}
                {counts.failed > 0 && ` · ${counts.failed} failed`}
                {counts.failed_clips > 0 && ` · ${counts.failed_clips} failed ${counts.failed_clips === 1 ? "clip" : "clips"}`}
                {counts.pending > 0 && ` · ${counts.pending} pending`}
              </p>
            </a>
          );
        })}
      </div>
      <section>
        <h2>Import CSV</h2>
        <form className="row" onSubmit={importCsv}>
          <input
            type="file"
            accept=".csv,text/csv"
            onChange={(e) => {
              const f = e.target.files?.[0] ?? null;
              setFile(f);
              if (f && !name) setName(f.name.replace(/\.csv$/i, ""));
            }}
          />
          <input placeholder="Concept name" value={name} onChange={(e) => setName(e.target.value)} />
          <button className="primary" disabled={!file}>
            Import
          </button>
        </form>
        <p className="hint">UTF-8 CSV with title and description. Optional: type (object or character) and animations (a JSON list of name and prompt pairs).</p>
        <ErrorText error={error} />
        {result && (
          <div className="notice">
            Imported {result.imported} entries into <a href={`#/concepts/${result.concept.id}`}>{result.concept.name}</a>{" "}
            and queued {result.generation.started} for their first iteration.
            {result.generation.errors.length > 0 && (
              <p className="error">Could not queue: {[...new Set(result.generation.errors)].join("; ")}</p>
            )}
            {result.skipped.length > 0 && (
              <ul>
                {result.skipped.map((s) => (
                  <li key={s.line}>
                    Line {s.line} skipped: {s.reason}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
      </section>
      <footer className="concept-status-legend" aria-labelledby="concept-status-legend-title">
        <h2 id="concept-status-legend-title">Status legend</h2>
        <ul>
          {Object.entries(conceptStatuses).map(([status, { label, description }]) => (
            <li key={status}>
              <span className={`badge badge-${status}`}>{label}</span>
              <span>{description}</span>
            </li>
          ))}
        </ul>
      </footer>
    </div>
  );
}
