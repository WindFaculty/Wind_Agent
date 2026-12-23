import { useEffect, useRef, useState } from "react";
import { openPreview, useClient, type Preview } from "@/shared/api";
import { Empty } from "@/shared/ui/Pane";
import css from "../Viewer.module.css";
import { readFrameMessage } from "../frame";
import type { ViewProps } from "./types";

interface Props extends ViewProps {
  workspaceId: string;
  path: string;
  /** Changes when the file does. */
  version: string;
  /** Clicks choose an element instead of using the page. */
  picking: boolean;
  onNote(id: string): void;
  /** The user followed a link to another page of the project. */
  onNavigate(path: string): void;
}

/**
 * A page of the project as a browser shows it. The frame has an origin of its
 * own, so scripts in the page cannot reach the app.
 */
export function HtmlView({ workspaceId, path, version, notes, reveal, picking, onSelect, onNote, onNavigate }: Props) {
  const client = useClient();
  const frame = useRef<HTMLIFrameElement>(null);
  const [page, setPage] = useState<Preview>();
  const [problem, setProblem] = useState<string>();
  const [loads, setLoads] = useState(0);

  useEffect(() => {
    let current = true;
    setProblem(undefined);
    openPreview(client, { workspace_id: workspaceId, path }).then(
      (next) => current && setPage(next),
      (error: unknown) => current && setProblem(error instanceof Error ? error.message : String(error)),
    );
    return () => {
      current = false;
    };
  }, [client, workspaceId, path, version]);

  const handlers = useRef({ onSelect, onNote, onNavigate });
  handlers.current = { onSelect, onNote, onNavigate };
  useEffect(() => {
    const listen = (event: MessageEvent) => {
      if (event.source === null || event.source !== frame.current?.contentWindow) return;
      const message = readFrameMessage(event.data);
      if (message?.type === "ready") {
        setLoads((count) => count + 1);
        handlers.current.onSelect(undefined);
        if (message.path && message.path !== "srcdoc" && message.path !== path) handlers.current.onNavigate(message.path);
      } else if (message?.type === "selection") handlers.current.onSelect(message.passage);
      else if (message?.type === "click") handlers.current.onNote(message.id);
    };
    window.addEventListener("message", listen);
    return () => window.removeEventListener("message", listen);
  }, [path]);

  const tell = (message: object) => frame.current?.contentWindow?.postMessage(message, "*");
  useEffect(() => {
    const items = notes.flatMap(({ note_id: id, anchor }) => (anchor.kind === "quote" ? [{ id, quote: anchor.quote }] : []));
    tell({ type: "windagent.highlight", items });
  }, [notes, loads]);
  useEffect(() => tell({ type: "windagent.pick", on: picking }), [picking, loads]);
  useEffect(() => {
    if (reveal) tell({ type: "windagent.reveal", id: reveal.id });
  }, [reveal]);

  if (problem !== undefined) return <Empty>{problem}</Empty>;
  if (!page) return <Empty>Đang mở trang.</Empty>;
  return <iframe ref={frame} className={css.frame} title={path} sandbox="allow-scripts" {...page} />;
}
