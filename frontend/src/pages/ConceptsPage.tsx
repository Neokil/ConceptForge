import { useState } from "react";
import { api } from "../api";
import type { ImportResult } from "../bindings/ImportResult";
import { ErrorText } from "../components/common";
import { useEvents, useLoader } from "../hooks";

export function ConceptsPage() {
  const { data: concepts, error: loadError, reload } = useLoader(api.concepts, []);
  useEvents(() => true, () => {}, reload);
  const [file, setFile] = useState<File | null>(null);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ImportResult | null>(null);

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
    <div>
      <h1>Concepts</h1>
      <ErrorText error={loadError} />
      {concepts?.length === 0 && <p className="hint">No concepts yet. Import a CSV to start.</p>}
      <div className="cards">
        {concepts?.map(({ concept, counts }) => (
          <a key={concept.id} className="card" href={`#/concepts/${concept.id}`}>
            <h3>{concept.name}</h3>
            <div className="progress small">
              <div className="progress-bar" style={{ width: `${(counts.accepted / Math.max(counts.total, 1)) * 100}%` }} />
            </div>
            <p>
              {counts.accepted}/{counts.total} accepted · {counts.review} in review
              {counts.generating > 0 && ` · ${counts.generating} generating`}
              {counts.failed > 0 && ` · ${counts.failed} failed`}
              {counts.pending > 0 && ` · ${counts.pending} pending`}
            </p>
          </a>
        ))}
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
        <p className="hint">UTF-8 with a header row containing the columns title and description.</p>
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
    </div>
  );
}
