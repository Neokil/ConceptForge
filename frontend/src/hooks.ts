import { useCallback, useEffect, useRef, useState } from "react";
import { subscribe } from "./api";
import type { Event } from "./bindings/Event";

/** Loads data and reloads it on demand. */
export function useLoader<T>(load: () => Promise<T>, deps: unknown[]) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const loadRef = useRef(load);
  loadRef.current = load;
  const reload = useCallback(() => {
    loadRef.current().then(
      (value) => {
        setData(value);
        setError(null);
      },
      (e: Error) => setError(e.message),
    );
  }, []);
  useEffect(reload, deps);
  return { data, error, reload };
}

/**
 * Calls `onEvent` for every server event matching `filter`, and `onChange`
 * (throttled) for events that are not only progress updates.
 */
export function useEvents(filter: (e: Event) => boolean, onEvent: (e: Event) => void, onChange: () => void) {
  const refs = useRef({ filter, onEvent, onChange });
  refs.current = { filter, onEvent, onChange };
  useEffect(() => {
    let timer: number | undefined;
    const unsubscribe = subscribe((event) => {
      if (!refs.current.filter(event)) return;
      refs.current.onEvent(event);
      if (!event.progress_only) {
        window.clearTimeout(timer);
        timer = window.setTimeout(() => refs.current.onChange(), 200);
      }
    });
    return () => {
      window.clearTimeout(timer);
      unsubscribe();
    };
  }, []);
}

/** Current location hash as a path, e.g. "#/entries/3" → "/entries/3". */
export function useHashPath(): string {
  const [path, setPath] = useState(() => window.location.hash.slice(1) || "/");
  useEffect(() => {
    const update = () => setPath(window.location.hash.slice(1) || "/");
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  return path;
}
