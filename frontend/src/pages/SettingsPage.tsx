import { useEffect, useState } from "react";
import { api } from "../api";
import type { Settings } from "../bindings/Settings";
import type { TestResult } from "../bindings/TestResult";
import type { WorkflowDetails } from "../bindings/WorkflowDetails";
import { ConfigEditor } from "../components/ConfigEditor";
import { ErrorText, action } from "../components/common";

export function SettingsPage() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [workflows, setWorkflows] = useState<WorkflowDetails[]>([]);
  const [test, setTest] = useState<TestResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const refreshProviders = async (s: Settings) => {
    const [result, wf] = await Promise.all([
      api.testConnections({ ollama: s.ollama, comfyui: s.comfyui }),
      api.workflows(),
    ]);
    setTest(result);
    setWorkflows(wf);
  };

  useEffect(() => {
    api.settings().then((s) => {
      setSettings(s);
      refreshProviders(s).catch((e: Error) => setError(e.message));
    }, (e: Error) => setError(e.message));
  }, []);

  if (!settings) return <ErrorText error={error} />;
  const update = (patch: Partial<Settings>) => {
    setSaved(false);
    setSettings({ ...settings, ...patch });
  };

  const save = action(setError, async () => {
    const result = await api.saveSettings(settings);
    setSettings(result);
    setSaved(true);
    window.dispatchEvent(new Event("settings-saved"));
    await refreshProviders(result);
  });

  const connection = (key: "ollama" | "comfyui", label: string) => {
    const status = test?.[key];
    return (
      <fieldset>
        <legend>{label}</legend>
        <div className="row">
          <label>
            <span>Host</span>
            <input
              value={settings[key].host}
              onChange={(e) => update({ [key]: { ...settings[key], host: e.target.value } })}
            />
          </label>
          <label>
            <span>Port</span>
            <input
              type="number"
              value={settings[key].port}
              onChange={(e) => update({ [key]: { ...settings[key], port: Number(e.target.value) } })}
            />
          </label>
        </div>
        {status && (
          <p className={status.ok ? "ok" : "error"}>
            {status.ok ? "Connected" : `Disconnected: ${status.error}`}
            {key === "ollama" && status.ok && ` · ${status.models.length} models installed, loaded: ${status.loaded.join(", ") || "none"}`}
          </p>
        )}
      </fieldset>
    );
  };

  return (
    <div>
      <h1>Settings</h1>
      <section>
        <h2>Connections</h2>
        {connection("ollama", "Ollama")}
        {connection("comfyui", "ComfyUI")}
        <button onClick={action(setError, () => refreshProviders(settings))}>Test &amp; refresh</button>
      </section>
      <section>
        <h2>Default generation settings</h2>
        <ConfigEditor
          value={settings.defaults}
          onChange={(defaults) => update({ defaults })}
          workflows={workflows}
          llmModels={test?.ollama.models ?? []}
        />
      </section>
      <section>
        <h2>Storage</h2>
        <label>
          <span>Output directory</span>
          <input
            className="wide-input"
            value={settings.output_directory ?? ""}
            placeholder="/home/user/GameConcepts"
            onChange={(e) => update({ output_directory: e.target.value || null })}
          />
        </label>
        <p className="hint">Must be an existing, writable directory.</p>
      </section>
      <ErrorText error={error} />
      <div className="row">
        <button className="primary" onClick={save}>
          Save
        </button>
        {saved && <span className="ok">Saved</span>}
      </div>
    </div>
  );
}
