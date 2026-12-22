import { useState } from "react";
import { api } from "../api";
import type { EntryStatus } from "../bindings/EntryStatus";
import type { Job } from "../bindings/Job";

/** A character waiting on its rig or clips is in review, not just "images accepted". */
export function displayStatus(entry: { status: EntryStatus; entry_type: string }): EntryStatus {
  return entry.entry_type === "character" && entry.status === "images_accepted" ? "model_review" : entry.status;
}

export function StatusBadge({ status }: { status: EntryStatus }) {
  const label = status === "model_review" ? "3D review" : status === "images_accepted" ? "Images accepted" : status;
  return <span className={`badge badge-${status}`}>{label}</span>;
}

export function ErrorText({ error }: { error: string | null | undefined }) {
  return error ? <p className="error">{error}</p> : null;
}

/** Progress of a queued or running job, with a button to cancel it. */
export function JobProgress({ job }: { job: Job | null | undefined }) {
  const [cancelling, setCancelling] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!job || (job.status !== "running" && job.status !== "queued")) return null;
  const labels = {
    prompt: "Writing prompt…",
    images: "Generating images…",
    finalize: "Finalizing approval…",
    models: "Generating 3D models…",
    character: "Generating character assets…",
  };
  const label = job.status === "queued"
    ? job.idle_model_id ? "Extra 3D variant queued" : job.step === "models" ? "3D models queued" : job.step === "finalize" ? "Approval queued" : "Queued"
    : job.idle_model_id ? "Generating an extra 3D variant…" : labels[job.step];
  const cancel = async (e: React.MouseEvent) => {
    e.stopPropagation();
    setCancelling(job.id);
    setError(null);
    try {
      await api.cancelJob(job.id);
    } catch (err) {
      setError((err as Error).message);
      setCancelling(null);
    }
  };
  return (
    <div className="job">
      <div className="progress">
        <div className="progress-bar" style={{ width: `${Math.round(job.progress * 100)}%` }} />
        <span>
          {cancelling === job.id ? "Cancelling…" : label} {(["images", "models", "character"].includes(job.step)) && `${Math.round(job.progress * 100)}%`}
        </span>
      </div>
      {job.step !== "finalize" && !job.idle_model_id && (
        <button className="small" disabled={cancelling === job.id} onClick={cancel}>Cancel</button>
      )}
      <ErrorText error={error} />
    </div>
  );
}

/** Runs an async action and reports errors; returns the wrapped handler. */
export function action(setError: (e: string | null) => void, fn: () => Promise<unknown>, after?: () => void) {
  return async () => {
    setError(null);
    try {
      await fn();
      after?.();
    } catch (e) {
      setError((e as Error).message);
    }
  };
}
