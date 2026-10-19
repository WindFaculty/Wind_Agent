import { useEffect, useState } from "react";
import type { AppStatus, ControlOutcome } from "../bindings";
import { useDesktopCommand, useDesktopQuery } from "../shared/ipc/client";
import { getMockScene, setMockScene, type MockSceneMode } from "../shared/ipc/mock";
import { isMockMode, onTransportModeChange, setMockMode } from "../shared/ipc/transport";
import { toggleTheme, useUiState } from "../shared/state/uiStore";
import { Badge, Button, Icon, IconButton, Modal, Select, StatusDot } from "../shared/ui";

const SCENES: MockSceneMode[] = ["live", "loading", "empty", "partial", "offline", "degraded", "error", "permission_required", "unavailable"];

export function TopBar() {
  const status = useDesktopQuery("app_status", undefined, { refetchIntervalMs: 15_000 });
  const ui = useUiState();
  const [, setTransportRevision] = useState(0);
  const [scene, setSceneState] = useState(getMockScene().mode);

  useEffect(() => onTransportModeChange(() => setTransportRevision((value) => value + 1)), []);

  const data = status.data as AppStatus | undefined;
  const online = status.isSuccess;
  const phase = status.isPending ? "INITIAL" : online ? "READY" : "OFFLINE";

  return (
    <header className="flex h-11 shrink-0 items-center gap-3 border-b border-line bg-surface-1 px-3">
      <div className="flex min-w-0 items-center gap-2.5">
        <span className="flex h-6 w-6 items-center justify-center rounded-md bg-accent text-[11px] font-extrabold text-white">
          W
        </span>
        <span className="text-[13px] font-bold tracking-tight text-heading">WindAgent</span>
        {data ? (
          <span className="hidden min-w-0 truncate font-mono text-[10.5px] text-subtle lg:inline" title={data.workspace_root ?? undefined}>
            {data.workspace_root}
          </span>
        ) : null}
      </div>

      <div className="flex-1" />

      <div className="flex items-center gap-2">
        <Badge tone={phase === "READY" ? "ok" : phase === "INITIAL" ? "neutral" : "bad"} dot>
          {phase === "READY" ? "host online" : phase === "INITIAL" ? "checking" : "host offline"}
        </Badge>
        <span className="hidden items-center gap-1.5 font-mono text-[10px] uppercase tracking-wider text-subtle xl:flex">
          <StatusDot tone={isMockMode() ? "info" : "ok"} />
          {isMockMode() ? "mock" : "real"}
        </span>
      </div>

      {isMockMode() ? (
        <label className="flex items-center gap-1.5 text-[10.5px] text-subtle" title="Mock scenario simulator: forces the global UX states">
          <Icon name="wand" size={13} />
          <Select
            aria-label="Mock scenario"
            className="h-6 w-36 text-[11px]"
            value={scene}
            onChange={(event) => {
              const mode = event.target.value as MockSceneMode;
              setSceneState(mode);
              setMockScene({ mode });
            }}
            options={SCENES.map((mode) => ({ label: mode, value: mode }))}
          />
        </label>
      ) : null}

      <button
        type="button"
        onClick={() => setMockMode(!isMockMode())}
        className="rounded border border-line px-1.5 py-0.5 font-mono text-[10px] uppercase tracking-wider text-muted hover:border-line-strong hover:text-text"
        title="Switch between the mock backend and Tauri IPC"
      >
        {isMockMode() ? "use real" : "use mock"}
      </button>

      <IconButton icon={ui.theme === "dark" ? "sun" : "moon"} label="Toggle theme" onClick={toggleTheme} />

      <EmergencyStop />
    </header>
  );
}

/**
 * The app-level stop (audit B-13).
 *
 * The Rust command existed while the renderer had no way to reach it, so an
 * operator could only stop a run by naming a task from a view that happened to
 * have one. This sits in the shell header, outside any task scope.
 *
 * The outcome stays on screen next to the button, and a failure keeps the dialog
 * open: an operator who pressed the one button that can kill every run has to be
 * able to read why nothing happened.
 */
function EmergencyStop() {
  const stop = useDesktopCommand("emergency_stop");
  const [asking, setAsking] = useState(false);
  const [note, setNote] = useState<{ tone: "ok" | "warn"; text: string } | null>(null);

  const fire = () =>
    stop.mutate(undefined, {
      onSuccess: (outcome: ControlOutcome) => {
        setAsking(false);
        if (outcome.kind !== "emergency_stop") {
          setNote({ tone: "warn", text: "host reported a task-scoped control" });
          return;
        }
        setNote(
          outcome.already_stopped
            ? { tone: "warn", text: "already stopped" }
            : { tone: "ok", text: `stopped all · ${outcome.revoked_approvals} approval(s) revoked` },
        );
      },
    });

  return (
    <>
      {note ? <Badge tone={note.tone}>{note.text}</Badge> : null}
      <Button
        size="sm"
        variant="danger"
        icon="alert"
        disabled={stop.isPending}
        onClick={() => setAsking(true)}
        title="Stop every run and revoke pending approvals"
      >
        Emergency stop
      </Button>

      <Modal
        open={asking}
        onClose={() => setAsking(false)}
        title="Stop everything?"
        width={440}
        footer={
          <>
            <Button size="sm" variant="ghost" disabled={stop.isPending} onClick={() => setAsking(false)}>
              Cancel
            </Button>
            <Button size="sm" variant="danger" icon="alert" loading={stop.isPending} onClick={fire}>
              Stop all runs
            </Button>
          </>
        }
      >
        <p className="text-[13px] leading-relaxed text-muted">
          Every agent turn is cancelled and <strong className="text-heading">every pending approval is revoked</strong>. There is no undo from this
          dialog.
        </p>
        {stop.error ? <p className="mt-3 text-[12px] text-bad">{stop.error.message}</p> : null}
      </Modal>
    </>
  );
}
