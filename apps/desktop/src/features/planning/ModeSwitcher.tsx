import { Lock } from "lucide-react";
import { useRef, useState } from "react";
import type { SessionMode } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import { activeHost } from "../../state/runtime";
import { useSessionStore, type SessionRecord } from "../../state/sessionStore";
import { useSettingsStore } from "../../state/settingsStore";
import { RadioGroup } from "./RadioGroup";
import { planningError } from "./planningActions";

export function composerMode(session: SessionRecord | undefined): SessionMode | undefined {
  return session?.mode?.value ?? (
    session?.loaded && !session.loadingPlanHistory && !session.planHistoryError ? "normal" : undefined
  );
}

export function ModeControls({ session, sending, onChange, orchestrationEnabled = false }: {
  session: SessionRecord | undefined;
  sending: boolean;
  onChange: (mode: SessionMode) => void;
  orchestrationEnabled?: boolean;
}) {
  const strings = vi.planning;
  const mode = composerMode(session);
  const running = session?.currentTurnId !== undefined;
  const options: Partial<Record<SessionMode, string>> = orchestrationEnabled
    ? { ...strings.modes, orchestrate: strings.modeNames.orchestrate }
    : strings.modes;
  return (
    <RadioGroup
      label={strings.modeLabel}
      options={options}
      value={mode}
      onChange={onChange}
      disabled={running || sending || !mode}
      title={running || sending ? strings.running : !mode ? strings.historyLoading : undefined}
      prefix={mode && mode !== "normal" ? (
        <span className="session-mode-lock" title={strings.readOnly} aria-label={strings.readOnly} role="img">
          <Lock size={12} aria-hidden="true" />
        </span>
      ) : undefined}
    />
  );
}

export function modeChangeError(next: SessionMode, cause: unknown): string {
  const code = cause instanceof RpcCallError ? cause.data?.code : undefined;
  return next === "orchestrate" && code === "invalid_params"
    ? vi.planning.orchestrateHostOnly
    : planningError(cause, vi.planning.modeFailed);
}

export function ModeSwitcher({ sessionId, sending }: { sessionId: string; sending: boolean }) {
  const session = useSessionStore((state) => state.sessions[sessionId]);
  const orchestrationEnabled = useSettingsStore(
    (state) => state.settings.orchestration?.enabled === true,
  );
  const mode = composerMode(session);
  const running = session?.currentTurnId !== undefined;
  const busy = useRef(false);
  const [error, setError] = useState<string>();

  async function change(next: SessionMode) {
    if (busy.current || running || sending || !mode || next === mode) return;
    busy.current = true;
    setError(undefined);
    try {
      await activeHost().call("session/set_mode", { session_id: sessionId, mode: next });
    } catch (cause) {
      setError(modeChangeError(next, cause));
    } finally {
      busy.current = false;
    }
  }

  return (
    <div>
      <ModeControls session={session} sending={sending} orchestrationEnabled={orchestrationEnabled}
        onChange={(next) => void change(next)} />
      {error ? <p className="error-text" role="alert">{error}</p> : null}
    </div>
  );
}
