import { useEffect, useRef, useState } from "react";
import { api, characterOutputUrl } from "../api";
import type { CharacterAngle } from "../bindings/CharacterAngle";
import type { CharacterModelMode } from "../bindings/CharacterModelMode";
import type { CharacterOutput } from "../bindings/CharacterOutput";
import type { GenerateCharacter } from "../bindings/GenerateCharacter";
import type { RequiredAnimation } from "../bindings/RequiredAnimation";
import type { ModelInspection, createModelComparison } from "../modelPreview";
import { ErrorText } from "./common";

const angles: CharacterAngle[] = ["right", "back", "left"];

export function CharacterPipeline({ entryId, savedMode, frontApproved, locked, outputs, animations, reload }: {
  entryId: number;
  savedMode: CharacterModelMode;
  frontApproved: boolean;
  locked: boolean;
  outputs: CharacterOutput[];
  animations: RequiredAnimation[];
  reload: () => void;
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
    } catch (error) {
      setError((error as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const generate = (input: GenerateCharacter) => act(() => api.generateCharacter(entryId, input));
  const approve = (id: number, approved: boolean) => act(() => api.approveCharacterOutput(id, approved));
  const rigs = outputs.filter((output) => output.kind === "rig" && output.filename);
  const activeRig = rigs.find((output) => output.approved);
  const blocked = locked || busy;
  const canBuild = mode === "single_image" || outputs.some((output) => output.kind === "view" && output.approved);

  return (
    <section>
      <h2>Character model</h2>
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
      <ErrorText error={error} />
      {frontApproved ? (
        <>
          {mode === "multi_image" && (
            <section>
              <h2>Additional views</h2>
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
            </section>
          )}
          <div className="row">
            <button className="primary" disabled={blocked || !canBuild} onClick={() => void generate({ kind: "rig" })}>
              {mode === "single_image" ? "Generate rig from front image" : "Generate rig from approved views"}
            </button>
          </div>
          <ArtifactReview versions={rigs} approve={approve} disabled={blocked} />
          {activeRig && (
            <section>
              <h2>Animation review</h2>
              {animations.length === 0 && <p className="hint">No animation clips are required for this character.</p>}
              {animations.map(({ name, prompt }) => (
                <details key={name}>
                  <summary>{name}{outputs.some((output) =>
                    output.kind === "animation" && output.rig_id === activeRig.id &&
                    output.name === name && output.prompt === prompt && output.approved) ? " · approved" : ""}</summary>
                  <p>{prompt}</p>
                  <ArtifactReview versions={outputs.filter((output) =>
                    output.kind === "animation" && output.rig_id === activeRig.id &&
                    output.name === name && output.prompt === prompt && output.filename)}
                    approve={approve} disabled={blocked} />
                  <button disabled={blocked} onClick={() => void generate({ kind: "animation", name })}>Generate clip</button>
                </details>
              ))}
            </section>
          )}
        </>
      ) : <p className="hint">Approve a front reference before generating a character model.</p>}
    </section>
  );
}

function ArtifactReview({ versions, approve, disabled }: {
  versions: CharacterOutput[];
  approve: (id: number, approved: boolean) => Promise<void>;
  disabled: boolean;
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
        : <CharacterPreview key={output.id} url={url} />}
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

function CharacterPreview({ url }: { url: string }) {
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
        <div className="model-viewport" ref={viewport} tabIndex={0} aria-label="Character model preview">
          {!inspection && <div className="placeholder">{error ?? "Loading 3D preview…"}</div>}
        </div>
      </div>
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
