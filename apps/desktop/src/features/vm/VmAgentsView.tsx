import {
  Bot,
  ChevronRight,
  Cpu,
  ExternalLink,
  Gauge,
  RefreshCw,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  Square,
} from "lucide-react";
import { useState, type FormEvent } from "react";
import type { VmSessionSummary } from "../../generated/protocol";
import { cancelSession, createSession, selectSession, sendPrompt } from "../../state/runtime";
import { useSessionStore, type SessionRecord } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { relativeTime, statusLabel } from "../workspace/sessionGroups";
import { formatBytes, type VmAction } from "./useVmStatus";
import { useVmAgents } from "./useVmAgents";
import { agentVmText } from "./agentVmText";
import {
  agentDot,
  describeAgentActivity,
  isAgentBusy,
  orderVmAgents,
  vmCreateOptions,
  vmStateLabel,
} from "./vmAgents";
import { VmOrphansSection } from "./VmOrphansPanel";
import { VmSpecFields, defaultVmSessionChoice, type VmSessionChoice } from "./VmSessionFields";
import { vmText } from "./vmText";
import "./vm.css";
import { VmAgentSteer } from "./VmAgentSteer";

/** Khung bên "Máy ảo": tạo agent chạy trong máy ảo và theo dõi từng agent. */
export function VmAgentsView({ workspaceId }: { workspaceId: string }) {
  const { sessions, error, reload } = useVmAgents(workspaceId);
  const records = useSessionStore((state) => state.sessions);
  const ordered = sessions ? orderVmAgents(sessions, records) : [];
  const count = sessions?.length ?? 0;

  return (
    <section className="vm-agents" aria-label={vmText.agentsLabel} data-testid="vm-agents-view">
      <VmAgentCreateForm workspaceId={workspaceId} onCreated={reload} />

      <div className="vm-section">
        <div className="vm-agents-head">
          <div className="vm-agents-head-title">
            <h3>{vmText.listTitle(count)}</h3>
          </div>
          <button
            type="button"
            className="ghost icon-button vm-refresh-btn"
            aria-label={vmText.refresh}
            title={vmText.refresh}
            onClick={reload}
          >
            <RefreshCw size={14} aria-hidden="true" />
          </button>
        </div>

        {error ? <p className="error-text vm-inline-alert" role="alert">{vmText.listFailed}</p> : null}
        {sessions === undefined && !error ? (
          <div className="vm-empty-state" role="status">
            <span className="muted">…</span>
          </div>
        ) : null}
        {sessions?.length === 0 ? (
          <div className="vm-empty-state">
            <span className="vm-empty-icon" aria-hidden="true">
              <Server size={18} />
            </span>
            <p className="muted">{vmText.listEmpty}</p>
          </div>
        ) : null}
        {ordered.length > 0 ? (
          <ul className="vm-agent-list" data-testid="vm-agent-list">
            {ordered.map((session) => (
              <li key={session.session_id}>
                <VmAgentCard
                  workspaceId={workspaceId}
                  session={session}
                  record={records[session.session_id]}
                />
              </li>
            ))}
          </ul>
        ) : null}
      </div>

      <VmOrphansSection />

      <div className="vm-security-note">
        <ShieldCheck size={15} aria-hidden="true" />
        <p>{vmText.guestNote}</p>
      </div>
    </section>
  );
}

export function VmAgentCreateForm({ workspaceId, onCreated }: {
  workspaceId: string;
  onCreated: () => void;
}) {
  const [name, setName] = useState("");
  const [task, setTask] = useState("");
  const [choice, setChoice] = useState<VmSessionChoice>({ ...defaultVmSessionChoice, execution: "vm" });
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  const ramGib = Math.max(1, Math.round(choice.ramMib / 1024));
  const specSummary = `${choice.processors} vCPU · ${ramGib}G · ${choice.scratchGib}G`;

  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setFailure(null);
    let sessionId: string;
    try {
      sessionId = await createSession(workspaceId, name.trim() || undefined, vmCreateOptions(choice));
    } catch {
      setFailure(vmText.createFailed);
      setBusy(false);
      return;
    }
    try {
      const text = task.trim();
      if (text) await sendPrompt(sessionId, [{ type: "text", text }]);
      setName("");
      setTask("");
    } catch {
      setFailure(vmText.promptFailed);
    } finally {
      setBusy(false);
      onCreated();
    }
  }

  return (
    <form className="vm-create" data-testid="vm-agent-create" onSubmit={(event) => void submit(event)}>
      <div className="vm-create-head">
        <span className="vm-create-badge" aria-hidden="true">
          <Cpu size={14} />
        </span>
        <h3>{vmText.createTitle}</h3>
      </div>

      <label className="vm-field">
        <span className="vm-field-label">{vmText.createName}</span>
        <input
          className="vm-input"
          value={name}
          placeholder={vmText.createNamePlaceholder}
          onChange={(event) => setName(event.target.value)}
          disabled={busy}
        />
      </label>

      <label className="vm-field">
        <span className="vm-field-label">{vmText.createTask}</span>
        <textarea
          className="vm-textarea"
          rows={3}
          value={task}
          placeholder={vmText.createTaskPlaceholder}
          data-testid="vm-agent-task"
          onChange={(event) => setTask(event.target.value)}
          disabled={busy}
        />
      </label>

      <details className="vm-create-spec">
        <summary>
          <span className="vm-spec-summary-left">
            <ChevronRight size={13} className="vm-spec-chevron" aria-hidden="true" />
            <SlidersHorizontal size={12} aria-hidden="true" />
            <span>{vmText.createSpec}</span>
          </span>
          <span className="vm-spec-pill" aria-hidden="true">{specSummary}</span>
        </summary>
        <div className="vm-create-spec-body">
          <VmSpecFields value={choice} onChange={(next) => setChoice({ ...next, execution: "vm" })} />
        </div>
      </details>

      <button type="submit" className="vm-submit-btn" data-testid="vm-agent-submit" disabled={busy}>
        <Bot size={15} aria-hidden="true" />
        <span>{busy ? vmText.creating_ : vmText.createSubmit}</span>
      </button>

      {failure ? <p className="error-text vm-inline-alert" role="alert">{failure}</p> : null}
    </form>
  );
}

export function VmAgentCard({ workspaceId, session, record, now = Date.now() }: {
  workspaceId: string;
  session: VmSessionSummary;
  record: SessionRecord | undefined;
  now?: number;
}) {
  const [busy, setBusy] = useState(false);
  const activity = describeAgentActivity(record);
  const dot = agentDot(activity);
  const status = session.status;
  const title = session.title?.trim() || session.session_id;
  const cpu = status.cpu_percent_x100 === undefined ? undefined : Number(status.cpu_percent_x100) / 100;
  const ram = status.ram_bytes === undefined ? undefined : Number(status.ram_bytes);

  async function run(action: VmAction) {
    setBusy(true);
    try {
      await action();
    } catch {
      // Lỗi mở phiên/dừng lượt đã hiện ở khung chat; thẻ chỉ bỏ trạng thái bận.
    } finally {
      setBusy(false);
    }
  }

  const openSession = () => run(() => selectSession(workspaceId, session.session_id));
  const openPanel = () => run(async () => {
    await selectSession(workspaceId, session.session_id);
    const ui = useUiStore.getState();
    ui.setInfoTab("vm");
    ui.setInfoVisible(true);
  });

  return (
    <article
      className={`vm-agent vm-agent-${activity.kind}`}
      data-testid="vm-agent"
      data-session-id={session.session_id}
    >
      <button
        type="button"
        className="vm-agent-title"
        onClick={() => void openSession()}
        disabled={busy}
        title={title}
      >
        <span
          className={`session-status-dot session-status-${dot}`}
          role="img"
          aria-label={statusLabel(dot)}
        />
        <span className="vm-agent-name">{title}</span>
        <span
          className={`vm-state-chip vm-state-${status.state}`}
          title={vmText.vmShort(vmStateLabel(status.state))}
        >
          {vmStateLabel(status.state)}
        </span>
        {record?.sharedVm ? (
          <span className="vm-state-chip" title={agentVmText.sharedSessionBadge}>
            {agentVmText.sharedSessionBadge}
          </span>
        ) : null}
      </button>

      <p className="vm-agent-activity" aria-live="polite">
        <strong>{activity.label}</strong>
        {activity.detail ? <span className="vm-agent-detail">{activity.detail}</span> : null}
      </p>

      {activity.output ? (
        <pre className="vm-agent-output" data-testid="vm-agent-output">{activity.output}</pre>
      ) : null}

      {activity.todo ? (
        <div className="vm-agent-todo">
          <progress max={activity.todo.total} value={activity.todo.done} />
          <span>{vmText.todoProgress(activity.todo.done, activity.todo.total)}</span>
        </div>
      ) : null}

      {status.message ? <p className="error-text vm-agent-message">{status.message}</p> : null}

      <div className="vm-agent-meta">
        {cpu !== undefined ? <span className="vm-meta-chip">CPU {cpu.toFixed(1)}%</span> : null}
        {ram !== undefined ? <span className="vm-meta-chip">RAM {formatBytes(ram)}</span> : null}
        <span className="vm-meta-time">{relativeTime(Number(session.updated_ms), now)}</span>
      </div>

      {isAgentBusy(activity) ? <VmAgentSteer sessionId={session.session_id} /> : null}

      <div className="vm-agent-actions">
        <button type="button" className="ghost small" onClick={() => void openSession()} disabled={busy}>
          <ExternalLink size={12} aria-hidden="true" /> {vmText.openSession}
        </button>
        <button type="button" className="ghost small" onClick={() => void openPanel()} disabled={busy}>
          <Gauge size={12} aria-hidden="true" /> {vmText.openVmPanel}
        </button>
        {isAgentBusy(activity) ? (
          <button
            type="button"
            className="ghost small vm-stop-btn"
            data-testid="vm-agent-stop"
            onClick={() => void run(() => cancelSession(session.session_id))}
            disabled={busy}
          >
            <Square size={12} aria-hidden="true" /> {vmText.stopTurn}
          </button>
        ) : null}
      </div>
    </article>
  );
}
