import { useEffect, useState } from "react";
import { api } from "../api";
import { nextReviewEntry } from "./NextEntryButton";

export type Step = { id: string; label: string };

/** Where the entry is in its process. Finished steps can be reopened. */
export function StepTimeline({ steps, current, complete, busy, canRevert, onRevert }: {
  steps: Step[];
  current: number;
  complete: boolean;
  busy: boolean;
  canRevert: (index: number) => boolean;
  onRevert: (index: number) => void;
}) {
  return (
    <ol className="timeline" aria-label="Progress">
      {steps.map((step, index) => {
        const done = complete || index < current;
        const state = done ? "done" : index === current ? "current" : "upcoming";
        const revertable = canRevert(index);
        const content = (
          <>
            <span className={`timeline-dot${state === "current" && busy ? " busy" : ""}`}>{done ? "✓" : index + 1}</span>
            <span className="timeline-label">{step.label}</span>
          </>
        );
        return (
          <li key={step.id} className={`timeline-step ${state}`} aria-current={state === "current" && !complete ? "step" : undefined}>
            {revertable ? (
              <button className="link" title={`Go back to ${step.label}`} onClick={() => onRevert(index)}>{content}</button>
            ) : <span className="timeline-item">{content}</span>}
          </li>
        );
      })}
    </ol>
  );
}

/** Shown when nothing is left to review in a collection. */
export function CollectionDialog({ conceptId, conceptName, onClose }: {
  conceptId: number;
  conceptName: string;
  onClose: () => void;
}) {
  const [other, setOther] = useState<{ id: number; name: string; waiting: number } | null | undefined>();
  const [generating, setGenerating] = useState(0);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.concepts().then((concepts) => {
      const mine = concepts.find(({ concept }) => concept.id === conceptId);
      setGenerating(mine?.counts.generating ?? 0);
      const next = concepts.find(({ concept, counts }) => concept.id !== conceptId && counts.review + counts.model_review > 0);
      setOther(next ? { id: next.concept.id, name: next.concept.name, waiting: next.counts.review + next.counts.model_review } : null);
    }, (failure: Error) => { setError(failure.message); setOther(null); });
  }, [conceptId]);

  const proceed = async () => {
    if (!other) return;
    try {
      const { entries } = await api.concept(other.id);
      const { next } = nextReviewEntry(entries, 0);
      window.location.hash = next ? `#/entries/${next.id}` : `#/concepts/${other.id}`;
      onClose();
    } catch (failure) {
      setError((failure as Error).message);
    }
  };

  return (
    <div className="dialog-backdrop" role="presentation" onClick={onClose}>
      <div className="dialog" role="dialog" aria-modal="true" aria-labelledby="collection-dialog-title" onClick={(event) => event.stopPropagation()}>
        <h2 id="collection-dialog-title">Nothing left to review in “{conceptName}”</h2>
        {generating > 0 && <p className="hint">{generating} {generating === 1 ? "entry is" : "entries are"} still generating here and will appear when ready.</p>}
        {other === undefined && <p className="hint">Looking for open reviews…</p>}
        {other && <p>Continue with collection <strong>“{other.name}”</strong>? It has {other.waiting} {other.waiting === 1 ? "item" : "items"} waiting for review.</p>}
        {other === null && <p>No other collection has open reviews.</p>}
        {error && <p className="error">{error}</p>}
        <div className="row">
          {other && <button className="primary" onClick={() => void proceed()}>Continue with “{other.name}”</button>}
          <button onClick={() => { window.location.hash = `#/concepts/${conceptId}`; onClose(); }}>Show this collection</button>
          <button onClick={onClose}>Stay here</button>
        </div>
      </div>
    </div>
  );
}
