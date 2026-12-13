import type { GenerationConfig } from "../bindings/GenerationConfig";
import type { WorkflowDetails } from "../bindings/WorkflowDetails";

type Props = {
  value: GenerationConfig;
  onChange: (value: GenerationConfig) => void;
  workflows: WorkflowDetails[];
  llmModels: string[];
  /** When given, values are shown as default/overridden relative to these defaults. */
  defaults?: GenerationConfig;
};

type NumberKey = "width" | "height" | "steps" | "guidance";

/** Editor for generation settings, used for the global defaults and for per-entry overrides. */
export function ConfigEditor({ value, onChange, workflows, llmModels, defaults }: Props) {
  const workflow = workflows.find((w) => w.info.id === value.workflow);
  const set = (patch: Partial<GenerationConfig>) => onChange({ ...value, ...patch });

  const marker = (overridden: boolean, reset: () => void) =>
    defaults ? (
      overridden ? (
        <span className="marker overridden">
          overridden{" "}
          <button type="button" className="link" onClick={reset}>
            reset
          </button>
        </span>
      ) : (
        <span className="marker">default</span>
      )
    ) : null;
  const differs = (key: keyof GenerationConfig) =>
    !!defaults && JSON.stringify(defaults[key]) !== JSON.stringify(value[key]);

  const numberField = (key: NumberKey, label: string, supported: boolean, fileValue: number | null) =>
    supported && (
      <label>
        <span>
          {label} {marker(differs(key), () => set({ [key]: defaults![key] }))}
        </span>
        <input
          type="number"
          step={key === "guidance" ? "0.1" : "1"}
          min={0}
          value={value[key] ?? ""}
          placeholder={fileValue != null ? `workflow: ${fileValue}` : "workflow default"}
          onChange={(e) => set({ [key]: e.target.value === "" ? null : Number(e.target.value) })}
        />
      </label>
    );

  return (
    <div className="form-grid">
      <label>
        <span>Prompt LLM {marker(differs("prompt_llm"), () => set({ prompt_llm: defaults!.prompt_llm }))}</span>
        <input
          list="llm-models"
          value={value.prompt_llm ?? ""}
          placeholder="vision-capable Ollama model"
          onChange={(e) => set({ prompt_llm: e.target.value || null })}
        />
        <datalist id="llm-models">
          {llmModels.map((m) => (
            <option key={m} value={m} />
          ))}
        </datalist>
      </label>
      <label>
        <span>Workflow {marker(differs("workflow"), () => set({ workflow: defaults!.workflow }))}</span>
        <select value={value.workflow ?? ""} onChange={(e) => set({ workflow: e.target.value || null })}>
          <option value="">— select —</option>
          {workflows.map((w) => (
            <option key={w.info.id} value={w.info.id}>
              {w.info.id}
            </option>
          ))}
        </select>
      </label>
      {workflow?.error && <p className="hint wide">Model lists unavailable: {workflow.error}</p>}
      {workflow &&
        Object.entries(workflow.info.models).map(([key, fileValue]) => {
          const options = workflow.model_options[key] ?? [];
          const current = value.models[key];
          const overridden = !!defaults && defaults.models[key] !== current;
          const setModel = (model: string | undefined) => {
            const models = { ...value.models };
            if (model) models[key] = model;
            else delete models[key];
            set({ models });
          };
          return (
            <label key={key}>
              <span>
                Model: {key} {marker(overridden, () => setModel(defaults!.models[key]))}
              </span>
              <input
                list={`models-${key}`}
                value={current ?? ""}
                placeholder={`workflow: ${fileValue}`}
                onChange={(e) => setModel(e.target.value || undefined)}
              />
              <datalist id={`models-${key}`}>
                {options.map((m) => (
                  <option key={m} value={m} />
                ))}
              </datalist>
            </label>
          );
        })}
      <label>
        <span>Variants {marker(differs("variants"), () => set({ variants: defaults!.variants }))}</span>
        <input
          type="number"
          min={1}
          max={16}
          value={value.variants}
          onChange={(e) => set({ variants: Math.max(1, Number(e.target.value)) })}
        />
      </label>
      {numberField("width", "Width", workflow?.info.supports_width ?? false, workflow?.info.width ?? null)}
      {numberField("height", "Height", workflow?.info.supports_height ?? false, workflow?.info.height ?? null)}
      {numberField("steps", "Steps", workflow?.info.supports_steps ?? false, workflow?.info.steps ?? null)}
      {numberField("guidance", "Guidance", workflow?.info.supports_guidance ?? false, workflow?.info.guidance ?? null)}
      {(workflow?.info.seed ?? true) && (
        <label>
          <span>Seed {marker(differs("seed"), () => set({ seed: defaults!.seed }))}</span>
          <div className="row">
            <select
              value={value.seed.mode}
              onChange={(e) => set({ seed: e.target.value === "fixed" ? { mode: "fixed", value: 0 } : { mode: "random" } })}
            >
              <option value="random">random</option>
              <option value="fixed">fixed</option>
            </select>
            {value.seed.mode === "fixed" && (
              <input
                type="number"
                min={0}
                value={value.seed.value}
                onChange={(e) => set({ seed: { mode: "fixed", value: Number(e.target.value) } })}
              />
            )}
          </div>
        </label>
      )}
    </div>
  );
}
