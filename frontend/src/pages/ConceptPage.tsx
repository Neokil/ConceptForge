import { useState } from "react";
import { api, imageUrl } from "../api";
import type { Job } from "../bindings/Job";
import { ErrorText, JobProgress, StatusBadge, displayStatus, action } from "../components/common";
import { useEvents, useLoader } from "../hooks";

export function ConceptPage({ id }: { id: number }) {
  const { data, error: loadError, reload } = useLoader(() => api.concept(id), [id]);
  const [jobs, setJobs] = useState<Record<number, Job | null>>({});
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ name: string; folder: string } | null>(null);
  useEvents(
    (e) => e.concept_id === id,
    (e) => setJobs((j) => ({ ...j, [e.entry_id]: e.job })),
    reload,
  );

  if (!data) return <ErrorText error={loadError} />;
  const { concept, counts, entries } = data;
  const open = counts.pending + counts.review + counts.failed;

  const generateAll = action(setError, async () => {
    const result = await api.generateConcept(id);
    setNotice(`Started ${result.started} entries.` + (result.errors.length ? ` Errors: ${result.errors.join("; ")}` : ""));
  }, reload);

  const saveEdit = action(setError, async () => {
    await api.updateConcept(id, { name: editing!.name, folder_name: editing!.folder });
    setEditing(null);
  }, reload);

  const remove = action(setError, async () => {
    if (!confirm(`Delete "${concept.name}" with all entries, images and its folder "${concept.folder_name}"?`)) return;
    await api.deleteConcept(id);
    window.location.hash = "#/";
  });

  return (
    <div>
      <p className="breadcrumb">
        <a href="#/">Concepts</a>
      </p>
      {editing ? (
        <div className="form-grid">
          <label>
            <span>Name</span>
            <input value={editing.name} onChange={(e) => setEditing({ ...editing, name: e.target.value })} />
          </label>
          <label>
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
            <h1>{concept.name}</h1>
            <p className="hint">
              Folder: {concept.folder_name} · {counts.accepted}/{counts.total} accepted
            </p>
          </div>
          <div className="row">
            <button className="primary" disabled={open === 0} onClick={generateAll}>
              Generate next iteration ({open})
            </button>
            <button
              disabled={counts.generating > 0}
              onClick={() => setEditing({ name: concept.name, folder: concept.folder_name })}
            >
              Rename
            </button>
            <button className="danger" disabled={counts.generating > 0} onClick={remove}>
              Delete
            </button>
          </div>
        </div>
      )}
      <ErrorText error={error} />
      {notice && <p className="notice">{notice}</p>}
      <table className="entries">
        <thead>
          <tr>
            <th></th>
            <th>#</th>
            <th>Title</th>
            <th>Iteration</th>
            <th>Status</th>
          </tr>
        </thead>
        <tbody>
          {entries.map(({ entry, iteration, thumbnail, job }) => (
            <tr key={entry.id} onClick={() => (window.location.hash = `#/entries/${entry.id}`)}>
              <td className="thumb">{thumbnail != null && <img src={imageUrl(thumbnail)} alt="" />}</td>
              <td>{entry.number}</td>
              <td>
                <a href={`#/entries/${entry.id}`}>{entry.title}</a>
                {entry.entry_type === "character" && <span className="hint"> · Character</span>}
                <div className="hint clamp">{entry.description}</div>
              </td>
              <td>{iteration ?? "–"}</td>
              <td>
                <StatusBadge status={displayStatus(entry)} />
                {entry.status === "generating" && <JobProgress job={jobs[entry.id] ?? job} />}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
