// Terminal PTY trong panel máy ảo: mở shell qua guestd, gõ phím và xem màn
// hình bằng xterm (nạp động để không phình bundle khởi động).
import type { RefObject } from "react";
import "@xterm/xterm/css/xterm.css";
import { useVmTerminal, type VmTerminalViewPhase } from "./useVmTerminal";
import { vmTerminalText } from "./vmTerminalText";
import "./vm.css";

const PHASE_LABEL: Record<Exclude<VmTerminalViewPhase, "idle">, string> = {
  opening: vmTerminalText.statusOpening,
  open: vmTerminalText.statusOpen,
  exited: vmTerminalText.statusExited,
  error: vmTerminalText.statusError,
};

export interface VmTerminalViewProps {
  phase: VmTerminalViewPhase;
  error?: string;
  detail?: string;
  containerRef?: RefObject<HTMLDivElement | null>;
  onOpen: () => void;
  onClose: () => void;
}

export function VmTerminalView({
  phase,
  error,
  detail,
  containerRef,
  onOpen,
  onClose,
}: VmTerminalViewProps) {
  return (
    <section className="vm-terminal" data-testid="vm-terminal">
      <h5>{vmTerminalText.title}</h5>
      {phase === "idle" ? (
        <>
          <button
            type="button"
            className="small"
            data-testid="vm-terminal-open"
            onClick={onOpen}
          >
            {vmTerminalText.open}
          </button>
          <p className="muted vm-note">{vmTerminalText.hint}</p>
        </>
      ) : (
        <>
          <div className="vm-terminal-toolbar">
            <span
              className={`vm-terminal-status vm-terminal-status-${phase}`}
              role="status"
              data-testid="vm-terminal-status"
            >
              {PHASE_LABEL[phase]}
            </span>
            <button
              type="button"
              className="small"
              data-testid="vm-terminal-close"
              onClick={onClose}
            >
              {vmTerminalText.close}
            </button>
          </div>
          {phase === "exited" ? (
            <p className="muted vm-note" data-testid="vm-terminal-exited">
              {detail ? vmTerminalText.exitedWithCode(detail) : vmTerminalText.exitedNote}
            </p>
          ) : null}
          {phase === "error" ? (
            <div className="vm-terminal-error" role="alert">
              <p className="error-text">
                {error ? `${vmTerminalText.failed}: ${error}` : vmTerminalText.failed}
              </p>
              <button
                type="button"
                className="small"
                data-testid="vm-terminal-retry"
                onClick={onOpen}
              >
                {vmTerminalText.retry}
              </button>
            </div>
          ) : null}
          <div
            className="vm-terminal-screen"
            ref={containerRef}
            data-testid="vm-terminal-screen"
            aria-label={vmTerminalText.screenLabel}
          />
        </>
      )}
    </section>
  );
}

export function VmTerminal({ sessionId }: { sessionId: string }) {
  const terminal = useVmTerminal(sessionId);
  return (
    <VmTerminalView
      phase={terminal.phase}
      error={terminal.error}
      detail={terminal.detail}
      containerRef={terminal.containerRef}
      onOpen={terminal.open}
      onClose={terminal.close}
    />
  );
}
