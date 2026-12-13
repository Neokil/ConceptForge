import type { EntryStatus } from "../bindings/EntryStatus";
import type { Job } from "../bindings/Job";

export function StatusBadge({ status }: { status: EntryStatus }) {
  return <span className={`badge badge-${status}`}>{status}</span>;
}

export function ErrorText({ error }: { error: string | null | undefined }) {
  return error ? <p className="error">{error}</p> : null;
}

export function JobProgress({ job }: { job: Job | null | undefined }) {
  if (!job || (job.status !== "running" && job.status !== "queued")) return null;
  const label = job.status === "queued" ? "Queued" : job.step === "prompt" ? "Writing prompt…" : "Generating images…";
  return (
    <div className="progress">
      <div className="progress-bar" style={{ width: `${Math.round(job.progress * 100)}%` }} />
      <span>
        {label} {job.step === "images" && `${Math.round(job.progress * 100)}%`}
      </span>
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
