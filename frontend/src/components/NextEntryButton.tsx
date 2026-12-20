import { api } from "../api";
import type { EntrySummary } from "../bindings/EntrySummary";
import { useEvents, useLoader } from "../hooks";

export function nextReviewEntry(entries: EntrySummary[], entryId: number, modelsOnly = false) {
  const current = entries.find(({ entry }) => entry.id === entryId)?.entry.number ?? 0;
  const waiting = entries.map(({ entry }) => entry)
    .filter((entry) => entry.id !== entryId && (entry.status === "model_review"
      || (entry.entry_type === "character" && entry.status === "images_accepted")
      || (!modelsOnly && entry.status === "review")));
  return { next: waiting.find((entry) => entry.number > current) ?? waiting[0], count: waiting.length };
}

/**
 * Jumps to the next entry of the concept that waits for review (after the current
 * one by number, wrapping around), so reviewing does not need the overview page.
 */
export function NextEntryButton({ conceptId, entryId }: { conceptId: number; entryId: number }) {
  const { data, reload } = useLoader(() => api.concept(conceptId), [conceptId]);
  useEvents((e) => e.concept_id === conceptId, () => {}, reload);

  const { next, count } = nextReviewEntry(data?.entries ?? [], entryId);
  const generating = data?.counts.generating ?? 0;

  return (
    <button
      className="primary"
      disabled={!next}
      title={next ? `${next.number}. ${next.title}` : generating > 0 ? `${generating} still generating` : undefined}
      onClick={() => next && (window.location.hash = `#/entries/${next.id}`)}
    >
      {next ? `Next to review (${count}) →` : generating > 0 ? "Waiting for generation…" : "Nothing left to review"}
    </button>
  );
}
