import { useState } from "react";
import { api } from "../api";
import type { EntryStatus } from "../bindings/EntryStatus";
import type { Job } from "../bindings/Job";

export function StatusBadge({ status }: { status: EntryStatus }) {
  return <span className={`badge badge-${status}`}>{status}</span>;
}

export function ErrorText({ error }: { error: string | null | undefined }) {
  return error ? <p className="error">{error}</p> : null;
}

/** Progress of a queued or running job, with a button to cancel it. */
export function JobProgress({ job }: { job: Job | null | undefined }) {
  const [cancelling, setCancelling] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!job || (job.status !== "running" && job.status !== "queued")) return null;
  const label = job.status === "queued" ? "Queued" : job.step === "prompt" ? "Writing prompt…" : "Generating images…";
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
          {cancelling === job.id ? "Cancelling…" : label} {job.step === "images" && `${Math.round(job.progress * 100)}%`}
        </span>
      </div>
      <button className="small" disabled={cancelling === job.id} onClick={cancel}>
        Cancel
      </button>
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
