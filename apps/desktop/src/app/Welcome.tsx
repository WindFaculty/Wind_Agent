import { FolderOpen, History, Plus, Sparkles } from "lucide-react";
import { useEffect, useId, useState } from "react";
import { sessionTitle } from "../features/workspace/sessionGroups";
import {
  VmSessionFields,
  defaultSessionChoiceFor,
  type VmSessionChoice,
} from "../features/vm/VmSessionFields";
import { vi } from "../i18n/vi";
import { createSession, selectSession } from "../state/runtime";
import { useSessionStore } from "../state/sessionStore";
import { useSettingsStore } from "../state/settingsStore";
import { useUiStore } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { focusExplorer } from "./shortcuts";

export function WindMark({
  size,
  className = "wind-mark",
}: {
  size?: number;
  className?: string;
} = {}) {
  // Split groups and header can render the mark at the same time.
  const id = useId();
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 512 512"
      fill="none"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={`${id}-bg`} x1="48" y1="32" x2="464" y2="480" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#16223C" />
          <stop offset="52%" stopColor="#0E1629" />
          <stop offset="100%" stopColor="#090E1B" />
        </linearGradient>
        <radialGradient id={`${id}-aura`} cx="56%" cy="54%" r="48%">
          <stop offset="0%" stopColor="#3B7BFF" stopOpacity="0.34" />
          <stop offset="55%" stopColor="#5C50DB" stopOpacity="0.14" />
          <stop offset="100%" stopColor="#090E1B" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${id}-rim`} x1="36" y1="24" x2="476" y2="488" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#7EB2FF" stopOpacity="0.65" />
          <stop offset="45%" stopColor="#3C588C" stopOpacity="0.38" />
          <stop offset="100%" stopColor="#223254" stopOpacity="0.55" />
        </linearGradient>
        <linearGradient id={`${id}-w`} x1="260" y1="198" x2="290" y2="394" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="55%" stopColor="#D7E9FF" />
          <stop offset="100%" stopColor="#8DBDFF" />
        </linearGradient>
        <linearGradient id={`${id}-streak`} x1="76" y1="220" x2="218" y2="220" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" stopOpacity="0.72" />
          <stop offset="45%" stopColor="#EAF4FF" />
          <stop offset="100%" stopColor="#FFFFFF" />
        </linearGradient>
        <linearGradient id={`${id}-spark`} x1="342" y1="98" x2="342" y2="202" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="55%" stopColor="#B9DCFF" />
          <stop offset="100%" stopColor="#76ADFF" />
        </linearGradient>
        <filter id={`${id}-glow`} x="-18%" y="-18%" width="136%" height="136%">
          <feDropShadow dx="0" dy="0" stdDeviation="11" floodColor="#4A80FF" floodOpacity="0.55" />
        </filter>
        <filter id={`${id}-spark-glow`} x="-30%" y="-30%" width="160%" height="160%">
          <feDropShadow dx="0" dy="0" stdDeviation="10" floodColor="#6FA8FF" floodOpacity="0.7" />
        </filter>
      </defs>
      <rect x="20" y="20" width="472" height="472" rx="108" fill={`url(#${id}-bg)`} />
      <rect x="20" y="20" width="472" height="472" rx="108" fill={`url(#${id}-aura)`} />
      <rect x="23" y="23" width="466" height="466" rx="105" stroke={`url(#${id}-rim)`} strokeWidth="6" />
      <g filter={`url(#${id}-glow)`}>
        <path d="M74 202 L198 202 L203 221 L110 218 Z" fill={`url(#${id}-streak)`} />
        <path d="M98 235 L206 235 L211 254 L126 251 Z" fill={`url(#${id}-streak)`} />
        <path
          d="M122 268 L214 268 L231 334 L276 218 L317 218 L334 334 L388 214 L430 214 L352 388 L308 388 L293 274 L244 388 L200 388 L176 285 L144 282 Z"
          fill={`url(#${id}-w)`}
        />
      </g>
      <path
        filter={`url(#${id}-spark-glow)`}
        d="M344 100 Q347 146 396 152 Q347 158 344 204 Q341 158 292 152 Q341 146 344 100 Z"
        fill={`url(#${id}-spark)`}
      />
    </svg>
  );
}

export function NewSessionButton({ workspaceId, placement }: {
  workspaceId: string;
  placement: "welcome" | "info" | "tab";
}) {
  const defaultExecution = useSettingsStore((state) => state.settings.default_execution);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [choiceTouched, setChoiceTouched] = useState(false);
  const [vmChoice, setVmChoice] = useState<VmSessionChoice>(() =>
    defaultSessionChoiceFor(defaultExecution),
  );

  useEffect(() => {
    if (!choiceTouched) {
      setVmChoice(defaultSessionChoiceFor(defaultExecution));
    }
  }, [defaultExecution, choiceTouched]);

  function updateChoice(next: VmSessionChoice) {
    setChoiceTouched(true);
    setVmChoice(next);
  }

  async function start() {
    setBusy(true);
    setFailed(false);
    try {
      const options =
        placement === "welcome"
          ? vmChoice.execution === "vm"
            ? {
                preset: vmChoice.preset,
                root_workload: vmChoice.rootWorkload,
                processors: vmChoice.processors,
                ram_mib: vmChoice.ramMib,
                ...(vmChoice.ramMaxMib > 0 ? { ram_max_mib: vmChoice.ramMaxMib } : {}),
                scratch_gib: vmChoice.scratchGib,
                ...(vmChoice.gui ? { gui: true } : {}),
              }
            : { execution: "host" as const, host_permission_mode: "auto" as const }
          : undefined;
      await createSession(workspaceId, undefined, options);
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }

  const primary = placement === "welcome";
  return (
    <>
      <button type="button" className={`start-session start-session-${placement}`}
        data-testid={primary ? "new-session" : `new-session-${placement}`}
        disabled={busy} onClick={() => void start()} title={vi.tabs.newSession}>
        {primary ? <Sparkles size={18} aria-hidden="true" /> : <Plus size={16} aria-hidden="true" />}
        {primary ? vi.tabs.newSession : placement === "info" ? vi.info.startSession : vi.tabs.newTab}
      </button>
      {primary ? <VmSessionFields value={vmChoice} onChange={updateChoice} /> : null}
      {failed ? <span role="alert" className="error-text">{vi.workspace.newSessionFailed}</span> : null}
    </>
  );
}

export function EmptyInfo({ workspaceId }: { workspaceId: string }) {
  return (
    <div className="info-empty" data-testid="info-empty">
      <svg viewBox="0 0 80 88" fill="none" aria-hidden="true">
        <g stroke="currentColor" strokeWidth="3.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M37 20H11q-7 0-7 7v51q0 7 7 7h40q7 0 7-7V43" />
          <path d="M15 38l3 3 6-6m7 4h15M15 53l3 3 6-6m7 4h15M15 68l3 3 6-6m7 4h15" opacity=".8" />
        </g>
        <path fill="var(--spark)" d="M57 6q2 12 14 14-12 2-14 14-2-12-14-14Q55 18 57 6M73 0q1 6 7 7-6 1-7 7-1-6-7-7 6-1 7-7M73 27q1 6 7 7-6 1-7 7-1-6-7-7 6-1 7-7" />
      </svg>
      <h3>{vi.info.noSession}</h3>
      <p>{vi.info.emptyHint}</p>
      <NewSessionButton placement="info" workspaceId={workspaceId} />
    </div>
  );
}

const shortcuts = [
  ["Ctrl+P", vi.tabs.findFile],
  ["Ctrl+N", vi.tabs.newSession],
  ["Ctrl+B", vi.tabs.toggleSide],
  ["Ctrl+\\", vi.tabs.split],
] as const;

function RecentSessions({ workspaceId }: { workspaceId: string }) {
  const sessions = useWorkspaceStore((state) => state.workspaces[workspaceId]?.sessions);
  const records = useSessionStore((state) => state.sessions);
  const [failed, setFailed] = useState(false);
  if (!sessions?.length) return null;
  const recent = [...sessions]
    .sort((left, right) => Number(right.updated_ms) - Number(left.updated_ms))
    .slice(0, 5);
  return (
    <section className="welcome-recent">
      <h4>{vi.tabs.recentSessions}</h4>
      <ul className="centre-recent">
        {recent.map((session) => (
          <li key={session.session_id}>
            <button type="button" className="ghost small" data-testid="recent-session" data-session-id={session.session_id}
              onClick={() => void selectSession(workspaceId, session.session_id).catch(() => setFailed(true))}>
              {sessionTitle(session, records[session.session_id])}
            </button>
          </li>
        ))}
      </ul>
      {failed ? <p role="alert" className="error-text">{vi.sessions.loadFailed}</p> : null}
    </section>
  );
}

export function EmptyCentre({ workspaceId }: { workspaceId: string }) {
  return (
    <div className="welcome-scroll">
      <div className="centre-empty" data-testid="centre-empty">
        <WindMark />
        <h2>{vi.tabs.emptyTitle}</h2>
        <p className="welcome-lead">{vi.tabs.emptyHint}</p>
        <NewSessionButton placement="welcome" workspaceId={workspaceId} />
        <div className="welcome-actions">
          <button type="button" data-testid="welcome-files" onClick={() => focusExplorer("filter")}>
            <FolderOpen size={21} aria-hidden="true" />
            <strong>{vi.tabs.openFile}</strong>
            <kbd>{shortcuts[0][0]}</kbd>
            <span>{vi.tabs.openFileHint}</span>
          </button>
          <button type="button" data-testid="welcome-history" onClick={() => useUiStore.getState().showActivity("sessions")}>
            <History size={21} aria-hidden="true" />
            <strong>{vi.tabs.history}</strong>
            <span>{vi.tabs.historyHint}</span>
          </button>
        </div>
        <RecentSessions workspaceId={workspaceId} />
        <div className="welcome-shortcuts">
          <h4>{vi.tabs.shortcuts}</h4>
          <ul>
            {shortcuts.map(([key, label]) => <li key={key}><kbd>{key}</kbd>{label}</li>)}
          </ul>
          <p>{vi.tabs.tip} · {vi.tabs.tipText}</p>
        </div>
      </div>
    </div>
  );
}
