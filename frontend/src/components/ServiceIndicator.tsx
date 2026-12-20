import { useEffect, useState } from "react";
import { api } from "../api";
import type { Reachability } from "../bindings/Reachability";
import type { ServiceHealth } from "../bindings/ServiceHealth";

const POLL_MS = 10_000;

/** Shows provider reachability, checked every 10 seconds and after saving settings. */
export function ServiceIndicator() {
  const [health, setHealth] = useState<ServiceHealth | null>(null);

  useEffect(() => {
    let active = true;
    const check = () =>
      api.status().then(
        (h) => active && setHealth(h),
        (e: Error) => {
          const down = { ok: false, error: `ConceptForge server: ${e.message}` };
          if (active) setHealth({ ollama: down, comfyui: down, modly: down });
        },
      );
    check();
    const timer = window.setInterval(check, POLL_MS);
    window.addEventListener("settings-saved", check);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener("settings-saved", check);
    };
  }, []);

  const dot = (name: string, status: Reachability | undefined) => (
    <a
      href="#/settings"
      className="service"
      title={!status ? `${name}: checking…` : status.ok ? `${name}: reachable` : `${name}: ${status.error}`}
    >
      <span className={`dot ${!status ? "" : status.ok ? "up" : "down"}`} />
      {name}
    </a>
  );

  return (
    <div className="services">
      {dot("Ollama", health?.ollama)}
      {dot("ComfyUI", health?.comfyui)}
      {dot("Modly", health?.modly)}
    </div>
  );
}
