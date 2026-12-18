import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import type { Terminal } from "@xterm/xterm";
import { activeHost } from "../../state/runtime";
import { VmTerminalConnection, type VmTerminalApi } from "./vmTerminalCore";
import { vmTerminalText } from "./vmTerminalText";

export type VmTerminalViewPhase = "idle" | "opening" | "open" | "exited" | "error";

export interface VmTerminalHook {
  phase: VmTerminalViewPhase;
  error: string | undefined;
  detail: string | undefined;
  containerRef: RefObject<HTMLDivElement | null>;
  open: () => void;
  close: () => void;
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function createHostApi(): VmTerminalApi {
  return {
    open: async (sessionId, cols, rows) => {
      const result = await activeHost().call("vm/terminal_open", {
        session_id: sessionId,
        cols,
        rows,
      });
      return result.terminal_id;
    },
    read: (sessionId, terminalId, offset) =>
      activeHost().call("vm/terminal_read", {
        session_id: sessionId,
        terminal_id: terminalId,
        offset,
      }),
    write: async (sessionId, terminalId, dataBase64) => {
      await activeHost().call("vm/terminal_write", {
        session_id: sessionId,
        terminal_id: terminalId,
        data_base64: dataBase64,
      });
    },
    resize: async (sessionId, terminalId, cols, rows) => {
      await activeHost().call("vm/terminal_resize", {
        session_id: sessionId,
        terminal_id: terminalId,
        cols,
        rows,
      });
    },
    close: async (sessionId, terminalId) => {
      await activeHost().call("vm/terminal_close", {
        session_id: sessionId,
        terminal_id: terminalId,
      });
    },
  };
}

/** Gắn một phiên terminal xterm vào tab Terminal của bảng máy ảo. */
export function useVmTerminal(sessionId: string): VmTerminalHook {
  const [phase, setPhase] = useState<VmTerminalViewPhase>("idle");
  const [error, setError] = useState<string | undefined>(undefined);
  const [detail, setDetail] = useState<string | undefined>(undefined);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const connectionRef = useRef<VmTerminalConnection | null>(null);
  const terminalRef = useRef<Terminal | null>(null);
  const observerRef = useRef<ResizeObserver | null>(null);
  const generationRef = useRef(0);
  const mountedRef = useRef(true);

  const disposeResources = useCallback((closeServer: boolean) => {
    observerRef.current?.disconnect();
    observerRef.current = null;
    const terminal = terminalRef.current;
    terminalRef.current = null;
    if (terminal) {
      try {
        terminal.dispose();
      } catch {
        // xterm đã bị hủy thì bỏ qua.
      }
    }
    const connection = connectionRef.current;
    connectionRef.current = null;
    if (connection && closeServer) {
      void connection.close().catch(() => {});
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      generationRef.current += 1;
      disposeResources(true);
    };
  }, [disposeResources]);

  useEffect(() => {
    setPhase("idle");
    setError(undefined);
    setDetail(undefined);
    return () => {
      generationRef.current += 1;
      disposeResources(true);
    };
  }, [sessionId, disposeResources]);

  useEffect(() => {
    if (phase !== "opening") return;
    const generation = ++generationRef.current;
    let cancelled = false;
    void (async () => {
      try {
        const [{ Terminal: XTerm }, { FitAddon }] = await Promise.all([
          import("@xterm/xterm"),
          import("@xterm/addon-fit"),
        ]);
        if (cancelled || generation !== generationRef.current || !mountedRef.current) return;
        const target = containerRef.current;
        if (!target) return;
        target.replaceChildren();
        const terminal = new XTerm({ cursorBlink: true, fontSize: 13 });
        const fit = new FitAddon();
        terminal.loadAddon(fit);
        terminal.open(target);
        fit.fit();
        terminalRef.current = terminal;
        const connection = new VmTerminalConnection({
          api: createHostApi(),
          sessionId,
          onData: (bytes) => terminal.write(bytes),
          onPhase: (next, phaseDetail) => {
            if (!mountedRef.current || generation !== generationRef.current) return;
            if (next === "open") {
              setPhase("open");
            } else if (next === "exited") {
              setPhase("exited");
              setDetail(phaseDetail);
            } else if (next === "error") {
              setPhase("error");
              setError(phaseDetail ?? vmTerminalText.failed);
            }
          },
          onError: (message) => {
            if (!mountedRef.current || generation !== generationRef.current) return;
            setError(message);
          },
        });
        connectionRef.current = connection;
        terminal.onData((data) => {
          void connection.write(data);
        });
        terminal.onResize(({ cols, rows }) => {
          void connection.resize(cols, rows);
        });
        if (typeof ResizeObserver !== "undefined") {
          const observer = new ResizeObserver(() => {
            try {
              fit.fit();
            } catch {
              // khung chưa đo được thì thôi.
            }
            void connection.resize(terminal.cols, terminal.rows);
          });
          observer.observe(target);
          observerRef.current = observer;
        }
        await connection.open(terminal.cols || 80, terminal.rows || 24);
      } catch (e) {
        if (cancelled || !mountedRef.current || generation !== generationRef.current) return;
        setPhase("error");
        setError(messageOf(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [phase, sessionId]);

  const open = useCallback(() => {
    generationRef.current += 1;
    disposeResources(true);
    setError(undefined);
    setDetail(undefined);
    setPhase("opening");
  }, [disposeResources]);

  const close = useCallback(() => {
    generationRef.current += 1;
    disposeResources(true);
    setError(undefined);
    setDetail(undefined);
    setPhase("idle");
  }, [disposeResources]);

  return { phase, error, detail, containerRef, open, close };
}
