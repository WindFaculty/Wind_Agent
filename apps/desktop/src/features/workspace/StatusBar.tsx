import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
import { useSessionStore } from "../../state/sessionStore";
import { useWorkspaceStore } from "../../state/workspaceStore";

export function StatusBar({ workspaceId }: { workspaceId: string }) {
  const phase = useHostStore((state) => state.phase);
  const mode = useHostStore((state) => state.mode);
  const locked = useWorkspaceStore((state) => state.workspaces[workspaceId]?.locked ?? false);
  const activeSession = useWorkspaceStore(
    (state) => state.activeSessionByWorkspace[workspaceId],
  );
  const session = useSessionStore((state) =>
    activeSession ? state.sessions[activeSession] : undefined,
  );
  const firstModel = useCatalogStore((state) => state.models[0]);

  const hostLabel =
    phase === "ready"
      ? vi.status.hostReady
      : phase === "starting"
        ? vi.status.hostStarting
        : vi.status.hostDisconnected;
  const model = session?.modelRef ?? firstModel;
  const modelLabel = model ? vi.chat.callBadge(model.provider_id, model.model_id) : vi.status.noModel;

  return (
    <footer className="status-bar">
      <span className={`status-dot status-${phase}`} aria-hidden="true" />
      <span>
        {vi.status.host}: {hostLabel}
        {mode === "mock" ? ` (${vi.status.mockMode})` : ""}
      </span>
      <span>{vi.status.lock}: {locked ? vi.status.locked : vi.status.unlocked}</span>
      <span>{vi.status.model}: {modelLabel}</span>
      {session?.compacting ? <span className="status-compacting">{vi.status.compacting}</span> : null}
    </footer>
  );
}
