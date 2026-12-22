// Thin wrappers around the backend API (docs/product.md §8.4).
import type { AcceptReview } from "./bindings/AcceptReview";
import type { ApproveModels } from "./bindings/ApproveModels";
import type { CharacterModelMode } from "./bindings/CharacterModelMode";
import type { ConceptDetails } from "./bindings/ConceptDetails";
import type { ConceptSummary } from "./bindings/ConceptSummary";
import type { ConceptUpdate } from "./bindings/ConceptUpdate";
import type { EntryDetails } from "./bindings/EntryDetails";
import type { EntryUpdate } from "./bindings/EntryUpdate";
import type { Event } from "./bindings/Event";
import type { GenerateResult } from "./bindings/GenerateResult";
import type { GenerateCharacter } from "./bindings/GenerateCharacter";
import type { ImportResult } from "./bindings/ImportResult";
import type { ModelReview } from "./bindings/ModelReview";
import type { ModelQuality } from "./bindings/ModelQuality";
import type { Review } from "./bindings/Review";
import type { RegenerateModel } from "./bindings/RegenerateModel";
import type { ServiceHealth } from "./bindings/ServiceHealth";
import type { Settings } from "./bindings/Settings";
import type { TestRequest } from "./bindings/TestRequest";
import type { TestResult } from "./bindings/TestResult";
import type { WorkflowDetails } from "./bindings/WorkflowDetails";

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const init: RequestInit = { method };
  if (body instanceof FormData) {
    init.body = body;
  } else if (body !== undefined) {
    init.body = JSON.stringify(body);
    init.headers = { "content-type": "application/json" };
  }
  const response = await fetch(`/api${path}`, init);
  const text = await response.text();
  const data = text ? JSON.parse(text) : null;
  if (!response.ok) {
    throw new Error(data?.error ?? `${response.status} ${response.statusText}`);
  }
  return data as T;
}

export const api = {
  settings: () => request<Settings>("GET", "/settings"),
  saveSettings: (settings: Settings) => request<Settings>("PUT", "/settings", settings),
  setIdleModelVariants: (enabled: boolean) => request<boolean>("PUT", "/settings/idle-model-variants", enabled),
  status: () => request<ServiceHealth>("GET", "/status"),
  testConnections: (connections: TestRequest) => request<TestResult>("POST", "/settings/test", connections),
  ollamaModels: () => request<string[]>("GET", "/providers/ollama/models"),
  workflows: () => request<WorkflowDetails[]>("GET", "/workflows"),

  concepts: () => request<ConceptSummary[]>("GET", "/concepts"),
  importConcept: (file: File, name: string) => {
    const form = new FormData();
    form.append("file", file);
    form.append("name", name);
    return request<ImportResult>("POST", "/concepts", form);
  },
  concept: (id: number) => request<ConceptDetails>("GET", `/concepts/${id}`),
  updateConcept: (id: number, update: ConceptUpdate) => request<unknown>("PATCH", `/concepts/${id}`, update),
  deleteConcept: (id: number) => request<null>("DELETE", `/concepts/${id}`),
  generateConcept: (id: number) => request<GenerateResult>("POST", `/concepts/${id}/generate`),

  entry: (id: number) => request<EntryDetails>("GET", `/entries/${id}`),
  updateEntry: (id: number, update: EntryUpdate) => request<unknown>("PATCH", `/entries/${id}`, update),
  setCharacterModelMode: (id: number, mode: CharacterModelMode) =>
    request<null>("PUT", `/entries/${id}/character-model-mode`, mode),
  generateCharacter: (id: number, input: GenerateCharacter) =>
    request<null>("POST", `/entries/${id}/character`, input),
  textureModels: () => request<TextureModel[]>("GET", "/texture-improver/models"),
  refineTexture: (kind: string, id: number, form: FormData) => request<{ images: string[] }>("POST", `/texture-improver/${kind}/${id}/refine`, form),
  upscaleTexture: (kind: string, id: number, form: FormData) => request<{ images: string[] }>("POST", `/texture-improver/${kind}/${id}/upscale`, form),
  applyTexture: (kind: string, id: number, form: FormData) => request<{ filename: string }>("PUT", `/texture-improver/${kind}/${id}/texture`, form),
  revertTexture: (kind: string, id: number) => request<{ filename: string }>("POST", `/texture-improver/${kind}/${id}/revert`),
  approveCharacterOutput: (id: number, approved: boolean) =>
    request<null>("POST", `/character-outputs/${id}/approve`, { approved }),
  setModelQuality: (id: number, quality: ModelQuality) =>
    request<null>("PUT", `/entries/${id}/model-quality`, quality),
  deleteEntry: (id: number) => request<null>("DELETE", `/entries/${id}`),
  generateEntry: (id: number) => request<null>("POST", `/entries/${id}/generate`),
  acceptEntry: (id: number, review: AcceptReview) => request<null>("POST", `/entries/${id}/accept`, review),
  reopenEntry: (id: number) => request<null>("POST", `/entries/${id}/reopen`),
  reopenModels: (id: number) => request<null>("POST", `/entries/${id}/reopen-models`),
  openFolder: (id: number) => request<null>("POST", `/entries/${id}/open-folder`),
  cancelJob: (id: number) => request<null>("POST", `/jobs/${id}/cancel`),
  retryFailedJobs: () => request<GenerateResult>("POST", "/jobs/retry-failed"),
  approveModels: (imageId: number, review: ApproveModels) => request<null>("POST", `/images/${imageId}/approve-models`, review),
  discardModels: (imageId: number) => request<null>("POST", `/images/${imageId}/discard-models`),
  saveModelReview: (imageId: number, review: ModelReview) => request<null>("PUT", `/images/${imageId}/model-review`, review),
  regenerateModel: (id: number, review: RegenerateModel) => request<null>("POST", `/models/${id}/regenerate`, review),
  saveReview: (iterationId: number, review: Review) => request<null>("PUT", `/iterations/${iterationId}/review`, review),
};

export const imageUrl = (id: number) => `/api/images/${id}`;
export const modelUrl = (id: number) => `/api/models/${id}`;
export const characterOutputUrl = (id: number) => `/api/character-outputs/${id}`;

// One shared EventSource for all components.
type Listener = (event: Event) => void;
const listeners = new Set<Listener>();
let source: EventSource | null = null;

export function subscribe(listener: Listener): () => void {
  listeners.add(listener);
  if (!source) {
    source = new EventSource("/api/events");
    source.onmessage = (message) => {
      const event = JSON.parse(message.data) as Event;
      listeners.forEach((l) => l(event));
    };
  }
  return () => listeners.delete(listener);
}

export type TextureModel = {
  kind: "character" | "object"; id: number; entry_id: number; collection: string; entry: string;
  label: string; filename: string; has_backup: boolean; preview: string | null;
};
