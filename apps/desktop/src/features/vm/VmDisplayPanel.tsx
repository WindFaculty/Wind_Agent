// G6 D2 · Khu "Màn hình" của bảng máy ảo: mở màn hình trực tiếp qua relay
// WebSocket loopback + noVNC (nạp động), chuyển Chỉ xem / Điều khiển.
import type { RefObject } from "react";
import { useVmDisplay } from "./useVmDisplay";
import type { VmDisplayPhase } from "./vmDisplayCore";
import { vmText } from "./vmText";
import "./vm.css";

const PHASE_LABEL: Record<Exclude<VmDisplayPhase, "idle">, string> = {
  starting: vmText.displayStarting,
  connected: vmText.displayConnected,
  disconnected: vmText.displayDisconnected,
  error: vmText.displayError,
};

export function displayPhaseLabel(phase: VmDisplayPhase): string {
  if (phase === "idle") return vmText.displayOpen;
  return PHASE_LABEL[phase];
}

export interface VmDisplayViewProps {
  phase: VmDisplayPhase;
  viewOnly: boolean;
  error?: string;
  guestConnected: boolean;
  viewerActive: boolean;
  containerRef?: RefObject<HTMLDivElement | null>;
  onOpen: () => void;
  onClose: () => void;
  onViewOnly: (value: boolean) => void;
}

export function VmDisplayView({
  phase,
  viewOnly,
  error,
  guestConnected,
  viewerActive,
  containerRef,
  onOpen,
  onClose,
  onViewOnly,
}: VmDisplayViewProps) {
  return (
    <section className="vm-display" data-testid="vm-display">
      <h5>{vmText.displayTitle}</h5>
      {phase === "idle" ? (
        <>
          <button
            type="button"
            className="small"
            data-testid="vm-display-open"
            onClick={onOpen}
          >
            {vmText.displayOpen}
          </button>
          <p className="muted vm-note">{vmText.displayHint}</p>
        </>
      ) : (
        <>
          <div className="vm-display-toolbar">
            <span
              className={`vm-display-status vm-display-status-${phase}`}
              role="status"
              data-testid="vm-display-status"
            >
              {displayPhaseLabel(phase)}
            </span>
            <div
              className="vm-display-modes"
              role="group"
              aria-label={vmText.displayModeLabel}
            >
              <button
                type="button"
                className="small"
                aria-pressed={viewOnly}
                data-testid="vm-display-viewonly"
                onClick={() => onViewOnly(true)}
              >
                {vmText.displayViewOnly}
              </button>
              <button
                type="button"
                className="small"
                aria-pressed={!viewOnly}
                data-testid="vm-display-control"
                onClick={() => onViewOnly(false)}
              >
                {vmText.displayControl}
              </button>
            </div>
            <button
              type="button"
              className="small"
              data-testid="vm-display-close"
              onClick={onClose}
            >
              {vmText.displayClose}
            </button>
          </div>
          {phase === "starting" ? (
            <p className="muted vm-note">{vmText.displayStartingNote}</p>
          ) : null}
          {guestConnected ? (
            <p className="muted vm-note" data-testid="vm-display-guest">
              {vmText.displayGuestConnected}
            </p>
          ) : null}
          {phase === "error" ? (
            <div className="vm-display-error" role="alert">
              <p className="error-text">
                {error ? `${vmText.displayFailed}: ${error}` : vmText.displayFailed}
              </p>
              <button
                type="button"
                className="small"
                data-testid="vm-display-retry"
                onClick={onOpen}
              >
                {vmText.displayRetry}
              </button>
            </div>
          ) : null}
          {viewerActive ? (
            <div
              className="vm-display-viewer"
              ref={containerRef}
              data-testid="vm-display-viewer"
              aria-label={vmText.displayViewerLabel}
            />
          ) : null}
        </>
      )}
    </section>
  );
}

export function VmDisplaySection({ sessionId }: { sessionId: string }) {
  const display = useVmDisplay(sessionId);
  return (
    <VmDisplayView
      phase={display.phase}
      viewOnly={display.viewOnly}
      error={display.error}
      guestConnected={display.guestConnected}
      viewerActive={display.viewerActive}
      containerRef={display.containerRef}
      onOpen={display.openDisplay}
      onClose={display.closeDisplay}
      onViewOnly={display.setViewOnly}
    />
  );
}
