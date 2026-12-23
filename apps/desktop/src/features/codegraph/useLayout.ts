import { useEffect, useRef, useState } from "react";
import { layoutGraph, updateLayout, type GraphLayout, type LayoutInput } from "./layout";

/** Beyond this share of new files a delta is worse than a fresh layout. */
const RELAYOUT_SHARE = 0.25;

function keepable(previous: GraphLayout | undefined, files: LayoutInput[]): GraphLayout | undefined {
  if (!previous?.files.length) return undefined;
  const known = new Set(previous.files.map((file) => file.path));
  const added = files.filter((file) => !known.has(file.path)).length;
  return added <= files.length * RELAYOUT_SHARE ? previous : undefined;
}

/** Survives closing the tab, so cards stay where the user saw them. */
const cache = new Map<string, GraphLayout>();

export function useLayout(
  key: string | undefined,
  files: LayoutInput[] | undefined,
  /** Read once per fresh layout, so resizing the window never reshuffles. */
  aspect?: () => number | undefined,
): GraphLayout | undefined {
  const [result, setResult] = useState<{ key?: string; layout: GraphLayout }>();
  const workerRef = useRef<Worker | undefined>(undefined);
  const ticket = useRef(0);

  useEffect(
    () => () => {
      workerRef.current?.terminate();
      workerRef.current = undefined;
    },
    [],
  );

  useEffect(() => {
    if (!files) return;
    const id = ++ticket.current;
    const slim = files.map(({ path, boundary }) => ({ path, boundary }));
    const previous = keepable(cache.get(key ?? ""), slim);
    const shape = previous ? undefined : aspect?.();
    const done = (layout: GraphLayout): void => {
      cache.set(key ?? "", layout);
      setResult({ key, layout });
    };
    if (typeof Worker === "undefined") {
      done(previous ? updateLayout(previous, slim) : layoutGraph(slim, shape));
      return;
    }
    workerRef.current ??= new Worker(new URL("./layout.worker.ts", import.meta.url), { type: "module" });
    const worker = workerRef.current;
    worker.onmessage = (event: MessageEvent<{ id: number; layout: GraphLayout }>) => {
      if (event.data.id === ticket.current) done(event.data.layout);
    };
    worker.onerror = () => done(previous ? updateLayout(previous, slim) : layoutGraph(slim, shape));
    worker.postMessage({ id, files: slim, previous, aspect: shape });
  }, [key, files]);

  return result && result.key === key ? result.layout : undefined;
}
