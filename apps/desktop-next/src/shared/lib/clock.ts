import { useSyncExternalStore } from "react";

let offset = 0;
let current = Date.now();
const listeners = new Set<() => void>();
let timer: ReturnType<typeof setInterval> | undefined;

/** The mock host starts at a fixed time; the real one shares the computer's clock. */
export function setHostTime(ms: number): void {
  offset = ms - Date.now();
  current = ms;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  timer ??= setInterval(() => {
    current = Date.now() + offset;
    for (const notify of listeners) notify();
  }, 10_000);
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0) return;
    clearInterval(timer);
    timer = undefined;
  };
}

/** Host time for "running for 12 minutes". One timer serves the whole app. */
export const useNow = (): number => useSyncExternalStore(subscribe, () => current);
