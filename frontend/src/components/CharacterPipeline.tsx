import { useEffect, useRef, useState } from "react";
import { api, characterOutputUrl } from "../api";
import type { CharacterAngle } from "../bindings/CharacterAngle";
import type { CharacterModelMode } from "../bindings/CharacterModelMode";
import type { CharacterOutput } from "../bindings/CharacterOutput";
import type { GenerateCharacter } from "../bindings/GenerateCharacter";
import type { RequiredAnimation } from "../bindings/RequiredAnimation";
import type { ModelInspection, TexturePick, createModelComparison } from "../modelPreview";
import { ErrorText } from "./common";
import { TextureEditor } from "./TextureEditor";

const angles: CharacterAngle[] = ["right", "back", "left"];

export function CharacterPipeline({ entryId, savedMode, stage, locked, outputs, animations, reload, advance }: {
  entryId: number;
  savedMode: CharacterModelMode;
  stage: "rig" | "animations";
  locked: boolean;
  outputs: CharacterOutput[];
  animations: RequiredAnimation[];
  reload: () => void;
  advance: () => Promise<void>;
}) {
  const [mode, setMode] = useState(savedMode);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setMode(savedMode), [savedMode]);

  const act = async (execute: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await execute();
      reload();
      return true;
    } catch (error) {
      setError((error as Error).message);
      return false;
    } finally {
      setBusy(false);
    }
  };
  const generate = (input: GenerateCharacter) => act(() => api.generateCharacter(entryId, input));
  const approve = async (id: number, approved: boolean) => {
    if (!(await act(() => api.approveCharacterOutput(id, approved))) || !approved) return;
    const output = outputs.find((candidate) => candidate.id === id);
    const finished = output?.kind === "animation" && animations.every((clip) =>
      clip.name === output.name || outputs.some((other) => other.kind === "animation" && other.approved
        && other.rig_id === output.rig_id && other.name === clip.name && other.prompt === clip.prompt));
    if (output?.kind !== "rig" && !finished) return;
    try {
      await advance();
    } catch (failure) {
      setError((failure as Error).message);
    }
  };
  const rigs = outputs.filter((output) => output.kind === "rig" && output.filename);
  const activeRig = rigs.find((output) => output.approved);
  const blocked = locked || busy;
  const canBuild = mode === "single_image" || outputs.some((output) => output.kind === "view" && output.approved);

  return (
    <section>
      <ErrorText error={error} />
      {stage === "animations" ? (
        activeRig && (
          <>
            {animations.length === 0 && <p className="hint">No animation clips are required for this character.</p>}
            {animations.map(({ name, prompt }) => {
              const attempts = outputs.filter((output) =>
                output.kind === "animation" && output.rig_id === activeRig.id &&
                output.name === name && output.prompt === prompt);
              const versions = attempts.filter((output) => output.filename);
              const approved = versions.some((output) => output.approved);
              const latestAttempt = attempts[0];
              const working = latestAttempt?.job_status === "queued" || latestAttempt?.job_status === "running";
              const failed = latestAttempt && (latestAttempt.job_status === "failed" || latestAttempt.job_status === "cancelled");
              const state = approved ? "approved" : working ? (latestAttempt.job_status === "running" ? "generating…" : "queued")
                : failed ? "failed" : versions.length ? "ready for review" : "not generated";
              return (
                <details key={name} className={`clip clip-${failed ? "failed" : working ? "working" : approved ? "approved" : "ready"}`}
                  open={!approved && (versions.length > 0 || !!failed)}>
                  <summary>{name} · {state}</summary>
                  <p>{prompt}</p>
                  {failed && <p className="error">{latestAttempt.job_status === "cancelled" ? "Cancelled" : latestAttempt.job_error ?? "Generation failed"}</p>}
                  <ArtifactReview versions={versions} approve={approve} disabled={busy} />
                  <button disabled={busy || working} onClick={() => void generate({ kind: "animation", name })}>
                    {versions.length || failed ? "Regenerate clip" : "Generate clip"}
                  </button>
                </details>
              );
            })}
          </>
        )
      ) : (
        <>
          <div className="row">
            <button className="primary" disabled={blocked || !canBuild} onClick={() => void generate({ kind: "rig" })}>
              {rigs.length ? "Regenerate rig" : mode === "single_image" ? "Generate rig from front image" : "Generate rig from approved views"}
            </button>
          </div>
          <ArtifactReview versions={rigs} approve={approve} disabled={blocked} editable reload={reload} />
          <details>
            <summary>Modeling input · {mode === "single_image" ? "single image" : "multiple images"}</summary>
            <label className="wide-input">
              <span>Pixal3D input mode</span>
              <select value={mode} disabled={busy} onChange={(event) => {
                const value = event.target.value as CharacterModelMode;
                void act(async () => {
                  await api.setCharacterModelMode(entryId, value);
                  setMode(value);
                });
              }}>
                <option value="single_image">Single image — use the front reference</option>
                <option value="multi_image">Multiple images — add more angles</option>
              </select>
            </label>
            {mode === "multi_image" && (
              <>
                <p className="hint">Approve at least one additional angle. Pixal3D uses the front image and the approved angles in their declared roles.</p>
                <div className="cards">
                  {angles.map((angle) => (
                    <div className="card" key={angle}>
                      <h3 className="character-angle">{angle}</h3>
                      <ArtifactReview versions={outputs.filter((output) =>
                        output.kind === "view" && output.name === angle && output.filename)}
                        approve={approve} disabled={blocked} />
                      <button disabled={blocked} onClick={() => void generate({ kind: "view", angle })}>
                        Generate {angle} view
                      </button>
                    </div>
                  ))}
                </div>
              </>
            )}
          </details>
        </>
      )}
    </section>
  );
}

function ArtifactReview({ versions, approve, disabled, editable, reload }: {
  versions: CharacterOutput[];
  approve: (id: number, approved: boolean) => Promise<void>;
  disabled: boolean;
  editable?: boolean;
  reload?: () => void;
}) {
  const [id, setId] = useState<number>();
  const output = versions.find((candidate) => candidate.id === id) ?? versions[0];
  if (!output) return null;
  const url = characterOutputUrl(output.id);
  return (
    <div className="character-artifact">
      {versions.length > 1 && (
        <label>
          <span>Version</span>
          <select value={output.id} onChange={(event) => setId(Number(event.target.value))}>
            {versions.map((candidate, index) => (
              <option key={candidate.id} value={candidate.id}>
                {versions.length - index}{candidate.mode ? ` · ${candidate.mode === "single_image" ? "single image" : "multiple images"}` : ""}
                {candidate.approved ? " · approved" : ""}
              </option>
            ))}
          </select>
        </label>
      )}
      {output.kind === "view" ? <img src={url} alt={`${output.name} A-pose reference`} />
        : <CharacterPreview key={`${output.id}-${output.filename}`} url={`${url}?v=${encodeURIComponent(output.filename ?? "")}`}
            editor={editable && output.filename && reload ? { id: output.id, filename: output.filename, disabled, reload } : undefined} />}
      <div className="row">
        <button disabled={disabled} onClick={() => void approve(output.id, !output.approved)}>
          {output.approved ? "Undo approval" : "Approve"}
        </button>
        {output.approved && <span className="ok">Approved</span>}
        <a href={url} download={output.filename ?? undefined}>Download {output.kind === "view" ? "image" : "GLB"}</a>
      </div>
    </div>
  );
}

function CharacterPreview({ url, editor }: {
  url: string;
  editor?: { id: number; filename: string; disabled: boolean; reload: () => void };
}) {
  const [selecting, setSelecting] = useState(false);
  const [pick, setPick] = useState<TexturePick>();
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const gallery = useRef<HTMLDivElement>(null);
  const viewport = useRef<HTMLDivElement>(null);
  const renderer = useRef<ReturnType<typeof createModelComparison> | null>(null);
  const [inspection, setInspection] = useState<ModelInspection>();
  const [error, setError] = useState<string | null>(null);
  const [skeleton, setSkeleton] = useState(false);
  const [playing, setPlaying] = useState(false);
  const [bone, setBone] = useState(0);
  const [degrees, setDegrees] = useState(0);
  useEffect(() => {
    let active = true;
    const host = gallery.current;
    const view = viewport.current;
    if (!host || !view) return;
    void import("../modelPreview").then(({ createModelComparison }) => {
      if (!active) return;
      const comparison = createModelComparison(host);
      renderer.current = comparison;
      comparison.add(view, url, (_, info) => setInspection(info), () => setError("3D preview unavailable"), true);
    }).catch(() => { if (active) setError("3D preview unavailable"); });
    return () => {
      active = false;
      renderer.current?.dispose();
      renderer.current = null;
    };
  }, [url]);

  return (
    <>
      <div className="model-gallery gallery" ref={gallery}>
        <div className={`model-viewport${selecting ? " selecting" : ""}`} ref={viewport} tabIndex={0} aria-label="Character model preview"
          onPointerDownCapture={(event) => { pointer.current = { x: event.clientX, y: event.clientY }; }}
          onClick={(event) => {
            const start = pointer.current;
            pointer.current = null;
            if (selecting && start && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 6) {
              setPick(renderer.current?.pick(event.clientX, event.clientY));
            }
          }}>
          {!inspection && <div className="placeholder">{error ?? "Loading 3D preview…"}</div>}
        </div>
      </div>
      {inspection && editor && (
        <label className="filter-toggle">
          <input type="checkbox" checked={selecting} onChange={(event) => setSelecting(event.target.checked)} />
          Select texture area
        </label>
      )}
      {inspection && editor && (
        <TextureEditor outputId={editor.id} filename={editor.filename} pick={pick} disabled={editor.disabled} reload={editor.reload} />
      )}
      {inspection && (
        <div className="row character-preview-controls">
          {inspection.joints.length > 0 && (
            <label className="filter-toggle">
              <input type="checkbox" checked={skeleton} onChange={(event) => {
                setSkeleton(event.target.checked);
                renderer.current?.setSkeleton(event.target.checked);
              }} />
              Show skeleton
            </label>
          )}
          {inspection.duration > 0 ? (
            <>
              <button onClick={() => {
                renderer.current?.setPlaying(!playing);
                setPlaying(!playing);
              }}>{playing ? "Pause" : "Play"}</button>
              <button onClick={() => renderer.current?.setAnimationTime(0)}>Restart clip</button>
              <span className="hint">{inspection.duration.toFixed(2)} s</span>
            </>
          ) : inspection.joints.length > 0 && (
            <>
              <label>
                <span>Test joint</span>
                <select value={bone} onChange={(event) => {
                  const index = Number(event.target.value);
                  setBone(index);
                  setDegrees(0);
                  renderer.current?.testJoint(index, 0);
                }}>
                  {inspection.joints.map((name, index) => <option value={index} key={index}>{name}</option>)}
                </select>
              </label>
              <label>
                <span>Rotation ({degrees}°)</span>
                <input type="range" min={-60} max={60} value={degrees} onChange={(event) => {
                  const angle = Number(event.target.value);
                  setDegrees(angle);
                  renderer.current?.testJoint(bone, angle);
                }} />
              </label>
            </>
          )}
        </div>
      )}
    </>
  );
}
