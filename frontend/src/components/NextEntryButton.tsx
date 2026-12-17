import { api } from "../api";
import { useEvents, useLoader } from "../hooks";

/**
 * Jumps to the next entry of the concept that waits for review (after the current
 * one by number, wrapping around), so reviewing does not need the overview page.
 */
export function NextEntryButton({ conceptId, entryId }: { conceptId: number; entryId: number }) {
  const { data, reload } = useLoader(() => api.concept(conceptId), [conceptId]);
  useEvents((e) => e.concept_id === conceptId, () => {}, reload);

  const entries = data?.entries.map((e) => e.entry) ?? [];
  const current = entries.find((e) => e.id === entryId)?.number ?? 0;
  const waiting = entries.filter((e) => e.status === "review" && e.id !== entryId);
  const next = waiting.find((e) => e.number > current) ?? waiting[0];
  const generating = data?.counts.generating ?? 0;

  return (
    <button
      className="primary"
      disabled={!next}
      title={next ? `${next.number}. ${next.title}` : generating > 0 ? `${generating} still generating` : undefined}
      onClick={() => next && (window.location.hash = `#/entries/${next.id}`)}
    >
      {next ? `Next to review (${waiting.length}) →` : generating > 0 ? "Waiting for generation…" : "Nothing left to review"}
    </button>
  );
}
