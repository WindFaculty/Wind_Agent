import { useVirtualizer } from "@tanstack/react-virtual";
import {
  AlertTriangle,
  ArrowDown,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  FileText,
  LayoutDashboard,
  Loader2,
  MessageSquare,
  ShieldAlert,
  Sparkles,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ContentBlock, HookOutcome, SessionSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { WindMark } from "../../app/Welcome";
import {
  activeHost,
  historyLoader,
  loadMoreHistory,
  retryTurn,
} from "../../state/runtime";
import { useReviewStore } from "../../state/reviewStore";
import {
  changesetsForTurn,
  useSessionStore,
  type AppliedChangeSet,
  type ChatItemState,
  type HookRanEvent,
  type PendingPermission,
  type TurnRecord,
} from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { PermissionCard } from "../permissions/PermissionCard";
import { composerMode } from "../planning/ModeSwitcher";
import { useVmStatus } from "../vm/useVmStatus";
import { agentVmText } from "../vm/agentVmText";
import { vmText } from "../vm/vmText";
import { sessionStatus, sessionTitle, statusLabel } from "../workspace/sessionGroups";
import { Composer } from "./Composer";
import { Markdown } from "./Markdown";
import { SessionWorkbench } from "./SessionWorkbench";
import { SubagentCard } from "./SubagentCard";
import { TodoList } from "./TodoList";
import { ToolCallRow } from "./ToolCallRow";
import { workbenchText } from "./workbenchText";
import "./workbench.css";
import {
  durationText,
  formatTokenCount,
  groupReadCalls,
  isInterruptedTurn,
  parseExternalWarning,
  shouldCollapsePrompt,
  shouldFollow,
  toolRowSummary,
  turnDurationMs,
  turnHeaderModel,
  turnRoutingNotes,
  turnStopReason,
  turnUsage,
} from "./turnFormat";

const FOLLOW_THRESHOLD = 48;

function UserText({ text }: { text: string }) {
  const [expanded, setExpanded] = useState(false);
  const collapsible = shouldCollapsePrompt(text);
  return (
    <>
      <p className={`user-text${collapsible && !expanded ? " is-clamped" : ""}`}>{text}</p>
      {collapsible ? (
        <button
          type="button"
          className="ghost small user-text-toggle"
          data-testid="user-text-toggle"
          onClick={() => setExpanded((value) => !value)}
        >
          {expanded ? vi.chat.showLess : vi.chat.showMore}
        </button>
      ) : null}
    </>
  );
}

function UserContent({ content }: { content: ContentBlock[] }) {
  return (
    <div className="user-content">
      {content.map((block, index) =>
        block.type === "text" ? (
          <UserText key={index} text={block.text} />
        ) : (
          <div className="file-chip" key={index}>
            <FileText size={12} aria-hidden="true" />
            <span>
              {vi.chat.fileAttachment(
                block.path,
                block.range?.start_line ?? 1,
                block.range?.end_line ?? block.range?.start_line ?? 1,
              )}
            </span>
          </div>
        ),
      )}
    </div>
  );
}

function MessageItem({
  workspaceId,
  sessionId,
  itemId,
  modelRef,
  streaming,
}: {
  workspaceId: string;
  sessionId: string;
  itemId: string;
  modelRef?: import("../../generated/protocol").ModelRef;
  streaming: boolean;
}) {
  const item = useSessionStore((state) => state.sessions[sessionId]?.items[itemId]);
  if (!item) return null;
  return (
    <ItemBody
      workspaceId={workspaceId}
      sessionId={sessionId}
      item={item}
      modelRef={modelRef}
      streaming={streaming}
    />
  );
}

export function ExternalWarningRow({ text, long }: { text: string; long: boolean }) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="external-warning" data-testid="external-warning" role="status">
      <div className="external-warning-head">
        <AlertTriangle size={14} className="external-warning-icon" aria-hidden="true" />
        <strong className="external-warning-prefix">{vi.chat.warningPrefix}</strong>
        {long ? (
          <button
            type="button"
            className="ghost small external-warning-toggle"
            data-testid="external-warning-toggle"
            aria-expanded={expanded}
            onClick={() => setExpanded((value) => !value)}
          >
            <span className={expanded ? "external-warning-full" : "external-warning-preview"}>
              {text}
            </span>
            <span className="external-warning-action">
              {expanded ? vi.chat.showLess : vi.chat.showMore}
            </span>
          </button>
        ) : (
          <span className="external-warning-text">{text}</span>
        )}
      </div>
    </div>
  );
}

function HookOutcomeIcon({ outcome }: { outcome: HookOutcome }) {
  if (outcome === "ran") return <Check size={12} aria-hidden="true" />;
  if (outcome === "blocked" || outcome === "skipped_unapproved") {
    return <ShieldAlert size={12} aria-hidden="true" />;
  }
  if (outcome === "timeout") return <Clock size={12} aria-hidden="true" />;
  return <X size={12} aria-hidden="true" />;
}

export function HookRanRow({ hook }: { hook: HookRanEvent }) {
  const outcomeLabel = vi.chat.hookRan.outcomes[hook.outcome];
  return (
    <div
      className={`hook-ran-row hook-ran-${hook.outcome}`}
      data-testid="hook-ran-row"
      data-outcome={hook.outcome}
      role="status"
    >
      <span className="hook-ran-icon">
        <HookOutcomeIcon outcome={hook.outcome} />
      </span>
      <span className="hook-ran-event">{vi.chat.hookRan.label} · {hook.event}</span>
      {hook.tool ? <code className="hook-ran-tool">{hook.tool}</code> : null}
      <span className="hook-ran-outcome">{outcomeLabel}</span>
      <span className="muted">{vi.chat.hookRan.duration(Number(hook.duration_ms))}</span>
      {hook.exit_code !== undefined ? (
        <span className="muted">{vi.chat.hookRan.exitCode(Number(hook.exit_code))}</span>
      ) : null}
      {hook.summary ? (
        <span className="hook-ran-summary" title={hook.summary}>
          {hook.summary}
        </span>
      ) : null}
    </div>
  );
}

function ItemBody({
  workspaceId,
  sessionId,
  item,
  modelRef,
  streaming,
}: {
  workspaceId: string;
  sessionId: string;
  item: ChatItemState;
  modelRef?: import("../../generated/protocol").ModelRef;
  streaming: boolean;
}) {
  if (item.kind === "user") {
    return (
      <div className="message message-user">
        <span className="message-author visually-hidden">{vi.chat.you}</span>
        {item.content ? <UserContent content={item.content} /> : null}
      </div>
    );
  }
  if (item.kind === "system_note") {
    return (
      <div className="message message-system-note" data-testid="system-note">
        <span className="muted">{vi.chat.continueNudge}</span>
      </div>
    );
  }
  if (item.kind === "reasoning") {
    return (
      <details className="message message-reasoning">
        <summary>
          <Sparkles size={12} aria-hidden="true" />
          <span>{vi.chat.reasoning}</span>
        </summary>
        <Markdown text={item.text} />
      </details>
    );
  }
  if (item.kind === "tool") {
    return item.tool ? (
      <ToolCallRow tool={item.tool} workspaceId={workspaceId} sessionId={sessionId} />
    ) : null;
  }
  if (item.kind === "subagent") {
    return item.subagent ? (
      <SubagentCard subagent={item.subagent} workspaceId={workspaceId} modelRef={modelRef} />
    ) : null;
  }
  const externalWarning = parseExternalWarning(item.text);
  if (externalWarning) {
    return <ExternalWarningRow text={externalWarning.body} long={externalWarning.long} />;
  }
  return (
    <div className="message message-assistant">
      <span className="message-author visually-hidden">{vi.chat.assistant}</span>
      <Markdown text={item.text} />
      {streaming && !item.complete ? (
        <span className="streaming-dot" aria-hidden="true" />
      ) : null}
    </div>
  );
}

function TurnError({ sessionId, turn }: { sessionId: string; turn: TurnRecord }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function retry() {
    setBusy(true);
    setError(null);
    try {
      await retryTurn(sessionId, turn.turnId);
    } catch {
      setError(vi.chat.sendFailed);
    } finally {
      setBusy(false);
    }
  }

  const interrupted = isInterruptedTurn(turn);
  return (
    <div className={`error-card${interrupted ? " is-warning" : ""}`} role="alert">
      <strong>{interrupted ? vi.chat.turnInterrupted : vi.chat.turnFailed}</strong>
      {turn.error ? <p>{turn.error}</p> : null}
      <p className="muted">
        {vi.chat.stopReason}: {vi.chat.stopReasonLabel(turn.stopReason ?? "")}
      </p>
      {error ? <p className="error-text">{error}</p> : null}
      <button type="button" className="ghost small" onClick={() => void retry()} disabled={busy}>
        {vi.chat.retry}
      </button>
    </div>
  );
}

function PendingPermissionCard({
  sessionId,
  requestId,
}: {
  sessionId: string;
  requestId: string;
}) {
  const pending = useSessionStore((state) => state.sessions[sessionId]?.permissions[requestId]);
  if (!pending) return null;
  return <PermissionCard request={pending.request} />;
}

function LiveActivity({
  sessionId,
  turn,
}: {
  sessionId: string;
  turn: TurnRecord;
}) {
  const items = useSessionStore((state) => state.sessions[sessionId]?.items);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const running = turn.itemIds
    .map((itemId) => items?.[itemId])
    .reverse()
    .find(
      (item) =>
        item?.tool !== undefined &&
        (item.tool.status === "pending" || item.tool.status === "running"),
    );
  const activeCall = [...turn.calls].reverse().find((call) => !call.finished);
  let action: string = vi.chat.live.wait;
  if (running?.tool) {
    const summary = toolRowSummary(running.tool);
    action = vi.chat.live.actions[running.tool.kind](summary.target);
  } else if (activeCall?.retry) {
    const delaySecs = Math.max(1, Math.round(activeCall.retry.delayMs / 1000));
    action = vi.chat.live.retrying(
      activeCall.retry.reason,
      activeCall.retry.attempt,
      activeCall.retry.maxAttempts,
      delaySecs,
    );
  } else if (turn.itemIds.some((itemId) => items?.[itemId]?.kind === "assistant")) {
    action = vi.chat.live.respond;
  }
  const seconds = turn.startedAt === undefined ? 0 : Math.max(0, Math.floor((now - turn.startedAt) / 1000));
  return (
    <div className="live-activity" data-testid="live-activity" role="status">
      <Loader2 size={13} className="tool-spin" aria-hidden="true" />
      <span>{vi.chat.live.elapsed(action, seconds)}</span>
    </div>
  );
}

function turnChangedFiles(changesets: AppliedChangeSet[]) {
  const files = new Map<
    string,
    { path: string; status: AppliedChangeSet["files"][number]["status"]; added: number; removed: number }
  >();
  for (const changeset of changesets) {
    for (const file of changeset.files) {
      const current = files.get(file.path);
      files.set(file.path, {
        path: file.path,
        status: file.status,
        added: (current?.added ?? 0) + Number(file.added),
        removed: (current?.removed ?? 0) + Number(file.removed),
      });
    }
  }
  return [...files.values()];
}

const STATUS_LETTERS = { added: "A", modified: "M", deleted: "D", renamed: "R" } as const;

function TurnChanges({
  workspaceId,
  sessionId,
  turnId,
  changesets,
}: {
  workspaceId: string;
  sessionId: string;
  turnId: string;
  changesets: AppliedChangeSet[];
}) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const files = turnChangedFiles(changesets);

  async function review(action: "keep" | "revert") {
    setBusy(true);
    setMessage(null);
    try {
      await useReviewStore.getState().review(activeHost(), workspaceId, {
        turn_id: turnId,
        scope: "all",
        targets: [],
        action,
      });
      setMessage(action === "keep" ? vi.chat.keepTurnDone : vi.chat.revertTurnDone);
    } catch {
      setMessage(vi.chat.reviewTurnFailed);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="turn-changes" data-testid="turn-changes">
      <div className="turn-changes-head">
        <span className="turn-changes-label">{vi.chat.turnChanges}</span>
        <span className="muted">{vi.sessions.changes(files.length)}</span>
      </div>
      <ul className="turn-change-files">
        {files.map((file) => (
          <li key={file.path} className="turn-change-file" data-path={file.path}>
            <span className={`file-status file-status-${file.status}`}>
              {STATUS_LETTERS[file.status]}
            </span>
            <span className="file-path" title={file.path}>
              {file.path}
            </span>
            <span className="muted">
              +{file.added} / −{file.removed}
            </span>
          </li>
        ))}
      </ul>
      <div className="turn-change-actions">
        <button
          type="button"
          className="small"
          data-testid="turn-review"
          onClick={() =>
            useUiStore.getState().openReview({
              workspaceId,
              sessionId,
              turnId,
              changesetId: changesets[0]?.changesetId,
            })
          }
        >
          {vi.chat.reviewTurn}
        </button>
        <button
          type="button"
          className="ghost small"
          data-testid="turn-keep"
          onClick={() => void review("keep")}
          disabled={busy}
        >
          {vi.chat.keepTurn}
        </button>
        <button
          type="button"
          className="ghost small"
          data-testid="turn-revert"
          onClick={() => void review("revert")}
          disabled={busy}
        >
          {vi.chat.revertTurn}
        </button>
      </div>
      {message ? <span className="muted">{message}</span> : null}
    </div>
  );
}

function TurnView({
  workspaceId,
  sessionId,
  turnId,
}: {
  workspaceId: string;
  sessionId: string;
  turnId: string;
}) {
  const turn = useSessionStore((state) =>
    state.sessions[sessionId]?.turns.find((candidate) => candidate.turnId === turnId),
  );
  const pending = useSessionStore((state) => state.sessions[sessionId]?.permissions);
  const allChangesets = useSessionStore((state) => state.sessions[sessionId]?.changesets);
  const hookRuns = useSessionStore((state) => state.sessions[sessionId]?.hookRuns);
  const items = useSessionStore((state) => state.sessions[sessionId]?.items);
  const running = useSessionStore(
    (state) => state.sessions[sessionId]?.currentTurnId === turnId,
  );
  if (!turn) return null;
  const changesets = changesetsForTurn(allChangesets, turnId);
  const turnHooks = (hookRuns ?? []).filter((entry) => entry.turnId === turnId);
  const showError =
    turn.state === "failed" ||
    turn.state === "failed_cleanup" ||
    turn.state === "interrupted" ||
    turn.state === "cancelled";
  const permissions = Object.entries(pending ?? {}).filter(
    (entry): entry is [string, PendingPermission] => entry[1]?.turnId === turnId,
  );
  const rendered = new Set<string>();
  const header = turnHeaderModel(turn);
  const routingNotes = turnRoutingNotes(turn);
  const usage = turnUsage(turn);
  const duration = durationText(turnDurationMs(turn));
  const stopReason = turnStopReason(turn);
  const entries = groupReadCalls(
    turn.itemIds.map((itemId) => ({ itemId, item: items?.[itemId] })),
  );
  const timeline = [
    ...entries.map((entry) => ({
      kind: "entry" as const,
      seq:
        entry.kind === "readGroup"
          ? (items?.[entry.itemIds[0] ?? ""]?.seq ?? 0)
          : (items?.[entry.itemId]?.seq ?? 0),
      entry,
    })),
    ...turnHooks.map((hook) => ({
      kind: "hook" as const,
      seq: hook.seq,
      hook: hook.update,
    })),
  ].sort((left, right) => left.seq - right.seq);
  const lastItemId = turn.itemIds[turn.itemIds.length - 1];
  const streamingItemId =
    running && lastItemId !== undefined && items?.[lastItemId]?.kind === "assistant"
      ? lastItemId
      : undefined;

  function permissionCards(itemId: string) {
    const toolCallId = items?.[itemId]?.tool?.toolCallId;
    const matching = permissions.filter(
      ([, entry]) => toolCallId !== undefined && entry.request.tool_call_id === toolCallId,
    );
    for (const [requestId] of matching) rendered.add(requestId);
    return matching.map(([requestId]) => (
      <PendingPermissionCard key={requestId} sessionId={sessionId} requestId={requestId} />
    ));
  }

  let splitIndex = 0;
  while (splitIndex < timeline.length) {
    const node = timeline[splitIndex];
    if (
      node?.kind === "entry" &&
      node.entry.kind === "single" &&
      items?.[node.entry.itemId]?.kind === "user"
    ) {
      splitIndex += 1;
      continue;
    }
    break;
  }
  const leadingUsers = timeline.slice(0, splitIndex);
  const agentTimeline = timeline.slice(splitIndex);

  function renderTimelineNode(node: (typeof timeline)[number]) {
    if (node.kind === "hook") {
      return <HookRanRow key={`hook-${node.seq}`} hook={node.hook} />;
    }
    const entry = node.entry;
    if (entry.kind === "readGroup") {
      return (
        <ReadGroup
          key={`group-${entry.itemIds[0]}`}
          workspaceId={workspaceId}
          sessionId={sessionId}
          itemIds={entry.itemIds}
        />
      );
    }
    const isUser = items?.[entry.itemId]?.kind === "user";
    return (
      <div
        key={entry.itemId}
        className={`turn-item${isUser ? " turn-item-user" : ""}`}
      >
        <MessageItem
          workspaceId={workspaceId}
          sessionId={sessionId}
          itemId={entry.itemId}
          modelRef={turn?.modelRef}
          streaming={entry.itemId === streamingItemId}
        />
        {permissionCards(entry.itemId)}
      </div>
    );
  }

  return (
    <article className="turn" data-turn-id={turnId}>
      {leadingUsers.map(renderTimelineNode)}
      <header className="turn-header" data-testid="turn-header">
        <span className="turn-agent-badge" aria-hidden="true">
          <Sparkles size={12} />
        </span>
        <span className="turn-agent-name">{vi.chat.assistant}</span>
        <span className="turn-model" title={header.title || undefined}>
          {header.label}
        </span>
        {routingNotes.map((note, index) => (
          <span
            key={`${note.cause}-${index}`}
            className="turn-routing-note"
            data-testid="turn-routing-note"
            data-cause={note.cause}
            title={note.title}
          >
            {note.text}
          </span>
        ))}
        {usage || duration || stopReason ? (
          <span className="turn-telemetry">
            {usage ? (
              <span className="turn-tokens">
                {vi.chat.tokensInOut(formatTokenCount(usage.input), formatTokenCount(usage.output))}
              </span>
            ) : null}
            {duration ? <span className="turn-duration">{duration}</span> : null}
            {stopReason ? (
              <span className="turn-stop" data-state={turn.state}>
                {stopReason}
              </span>
            ) : null}
          </span>
        ) : null}
      </header>
      <div className="turn-agent-body">
        {turn.safetyVerdicts?.map((entry, index) => (
          <div key={`${entry.tool_call_id}-${index}`} className="turn-safety" data-testid="safety-verdict">
            <span className="turn-routing-note" data-verdict={entry.verdict}>
              {entry.verdict === "allow" ? vi.safety.allow : vi.safety.block}
            </span>
            <span title={`${entry.summary} · ${entry.reason}`}>
              {entry.tool} · {entry.summary} · {entry.reason}
            </span>
            <small>
              {entry.model === "policy" ? vi.safety.rule : entry.model} · {entry.latency_ms} ms
              {entry.p_block !== undefined ? " · " + vi.safety.probability(entry.p_block) : null}
            </small>
          </div>
        ))}
        {agentTimeline.map(renderTimelineNode)}
        {permissions
          .filter(([requestId]) => !rendered.has(requestId))
          .map(([requestId]) => (
            <PendingPermissionCard key={requestId} sessionId={sessionId} requestId={requestId} />
          ))}
        {changesets.length > 0 ? (
          <TurnChanges
            workspaceId={workspaceId}
            sessionId={sessionId}
            turnId={turnId}
            changesets={changesets}
          />
        ) : null}
        {running ? <LiveActivity sessionId={sessionId} turn={turn} /> : null}
        {showError ? <TurnError sessionId={sessionId} turn={turn} /> : null}
      </div>
    </article>
  );
}

function ReadGroup({
  workspaceId,
  sessionId,
  itemIds,
}: {
  workspaceId: string;
  sessionId: string;
  itemIds: string[];
}) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="tool-group" data-testid="tool-read-group">
      <button
        type="button"
        className="tool-group-line"
        data-testid="tool-read-group-toggle"
        aria-expanded={expanded}
        onClick={() => setExpanded((value) => !value)}
      >
        <span className="tool-status-icon tool-status-completed" aria-hidden="true">
          <FileText size={12} />
        </span>
        <span className="tool-verb">{vi.chat.readGroup(itemIds.length)}</span>
        {expanded ? (
          <ChevronDown size={13} aria-hidden="true" className="tool-caret" />
        ) : (
          <ChevronRight size={13} aria-hidden="true" className="tool-caret" />
        )}
      </button>
      {expanded ? (
        <div className="tool-group-items">
          {itemIds.map((itemId) => (
            <ReadGroupItem
              key={itemId}
              workspaceId={workspaceId}
              sessionId={sessionId}
              itemId={itemId}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}

type SessionLayout = "workbench" | "chat";

function ChatTopBar({
  workspaceId,
  sessionId,
  turnCount,
  layout,
  onLayoutChange,
}: {
  workspaceId: string;
  sessionId: string;
  turnCount: number;
  layout: SessionLayout;
  onLayoutChange: (next: SessionLayout) => void;
}) {
  const summary = useWorkspaceStore((state) =>
    state.workspaces[workspaceId]?.sessions.find((entry) => entry.session_id === sessionId),
  );
  const record = useSessionStore((state) => state.sessions[sessionId]);
  const fallback: SessionSummary = {
    session_id: sessionId,
    workspace_id: workspaceId,
    updated_ms: 0,
  };
  const title = sessionTitle(summary ?? fallback, record);
  const status = sessionStatus(summary ?? fallback, record);
  const mode = composerMode(record);
  const isSharedVm = Boolean(summary?.shared_vm || record?.sharedVm);
  return (
    <header className="chat-topbar" data-testid="chat-topbar">
      <div className="chat-topbar-left">
        <span
          className={`session-status-dot session-status-${status}`}
          title={statusLabel(status)}
          aria-label={statusLabel(status)}
          role="img"
        />
        <h2 className="chat-topbar-title" title={title}>
          {title}
        </h2>
        {isSharedVm ? (
          <span className="chat-topbar-mode" data-testid="shared-vm-badge">
            {agentVmText.sharedSessionBadge}
          </span>
        ) : null}
        {mode && mode !== "normal" ? (
          <span className="chat-topbar-mode">{vi.planning.modeNames[mode]}</span>
        ) : null}
      </div>
      <div className="chat-topbar-meta">
        <div
          className="chat-layout-switch"
          role="group"
          aria-label={workbenchText.layoutGroupLabel}
        >
          <button
            type="button"
            className={`chat-layout-btn${layout === "workbench" ? " is-active" : ""}`}
            aria-pressed={layout === "workbench"}
            data-testid="chat-layout-workbench"
            onClick={() => onLayoutChange("workbench")}
          >
            <LayoutDashboard size={12} aria-hidden="true" />
            <span>{workbenchText.layoutWorkbench}</span>
          </button>
          <button
            type="button"
            className={`chat-layout-btn${layout === "chat" ? " is-active" : ""}`}
            aria-pressed={layout === "chat"}
            data-testid="chat-layout-chat"
            onClick={() => onLayoutChange("chat")}
          >
            <MessageSquare size={12} aria-hidden="true" />
            <span>{workbenchText.layoutChat}</span>
          </button>
        </div>
        {turnCount > 0 ? (
          <span className="chat-topbar-pill">{vi.chat.turnCount(turnCount)}</span>
        ) : null}
      </div>
    </header>
  );
}

function ReadGroupItem({
  workspaceId,
  sessionId,
  itemId,
}: {
  workspaceId: string;
  sessionId: string;
  itemId: string;
}) {
  const item = useSessionStore((state) => state.sessions[sessionId]?.items[itemId]);
  if (!item?.tool) return null;
  return <ToolCallRow tool={item.tool} workspaceId={workspaceId} sessionId={sessionId} />;
}

/** Session load errors and history controls stay outside the virtualised rows. */
function ChatHistoryBar({
  sessionId,
  hasMoreBefore,
  loadingMore,
  loadError,
}: {
  sessionId: string;
  hasMoreBefore: boolean;
  loadingMore: boolean;
  loadError?: string;
}) {
  if (!hasMoreBefore && !loadError) return null;
  return (
    <div className="chat-history-bar">
      {loadError ? <span className="error-text">{vi.session.loadFailed}</span> : null}
      {hasMoreBefore ? (
        <button
          type="button"
          className="ghost small load-more"
          onClick={() => void loadMoreHistory(sessionId)}
          disabled={loadingMore}
        >
          {loadingMore ? vi.chat.loadingMore : vi.chat.loadMore}
        </button>
      ) : null}
    </div>
  );
}

function ChatStream({
  workspaceId,
  sessionId,
  turnKeys,
}: {
  workspaceId: string;
  sessionId: string;
  turnKeys: string;
}) {
  const rewinds = useSessionStore((state) => state.sessions[sessionId]?.rewinds);
  const hookRuns = useSessionStore((state) => state.sessions[sessionId]?.hookRuns);
  const restoredFiles = useSessionStore((state) => state.sessions[sessionId]?.restoredFiles);
  const compacting = useSessionStore((state) => state.sessions[sessionId]?.compacting != null);
  const loadError = useSessionStore((state) => state.sessions[sessionId]?.loadError);
  const hasMoreBefore = useSessionStore(
    (state) => state.sessions[sessionId]?.hasMoreBefore ?? false,
  );
  const loadingMore = useSessionStore(
    (state) => state.sessions[sessionId]?.loadingMore ?? false,
  );
  const list = [
    ...(turnKeys.length === 0 ? [] : turnKeys.split("\n")).map((line) => {
      const [turnId = "", startedSeq = "0"] = line.split("\t");
      return { kind: "turn" as const, key: turnId, seq: Number(startedSeq), turnId };
    }),
    ...(rewinds ?? []).map(({ seq, update }) => ({
      kind: "rewound" as const,
      key: `rewound-${seq}`,
      seq,
      update,
    })),
    ...(hookRuns ?? [])
      .filter((entry) => entry.turnId === undefined)
      .map(({ seq, update }) => ({
        kind: "hook" as const,
        key: `hook-${seq}`,
        seq,
        update,
      })),
  ].sort((left, right) => left.seq - right.seq);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [following, setFollowing] = useState(true);

  const virtualizer = useVirtualizer({
    count: list.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 180,
    overscan: 6,
    getItemKey: (index) => list[index]?.key ?? index,
  });
  const totalSize = virtualizer.getTotalSize();

  useEffect(() => {
    setFollowing(true);
    if (list.length > 0) virtualizer.scrollToIndex(list.length - 1, { align: "end" });
    // A session switch starts at the newest content.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId]);

  useEffect(() => {
    if (!following || list.length === 0) return;
    virtualizer.scrollToIndex(list.length - 1, { align: "end" });
    // Dynamic row heights and streaming text change totalSize; follow them.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [following, list.length, totalSize]);

  function onScroll() {
    const scroller = scrollRef.current;
    if (!scroller) return;
    const next = shouldFollow(
      scroller.scrollHeight,
      scroller.scrollTop,
      scroller.clientHeight,
      FOLLOW_THRESHOLD,
    );
    setFollowing((current) => (current === next ? current : next));
  }

  function jumpToBottom() {
    setFollowing(true);
    if (list.length > 0) virtualizer.scrollToIndex(list.length - 1, { align: "end" });
  }

  async function stress() {
    if (!import.meta.env.DEV) return;
    const module = await import("./devMock");
    module.seedStressSession(sessionId, 2000);
  }

  return (
    <>
      <ChatHistoryBar
        sessionId={sessionId}
        hasMoreBefore={hasMoreBefore}
        loadingMore={loadingMore}
        loadError={loadError}
      />
      <div className="chat-stage">
        <div className="chat-scroll" ref={scrollRef} onScroll={onScroll}>
          {list.length === 0 ? (
            <div className="chat-empty">
              <WindMark className="chat-empty-mark" />
              <h3>{vi.app.title}</h3>
              <p className="empty-state">{vi.chat.empty}</p>
              <span className="chat-empty-hint">{vi.chat.composerHint}</span>
              {import.meta.env.DEV ? (
                <button
                  type="button"
                  className="ghost small dev-stress"
                  data-testid="dev-stress"
                  onClick={() => void stress()}
                >
                  {vi.chat.devStress}
                </button>
              ) : null}
            </div>
          ) : (
            <div className="chat-virtual" style={{ height: totalSize }}>
              {virtualizer.getVirtualItems().map((row) => {
                const entry = list[row.index];
                if (!entry) return null;
                return (
                  <div
                    key={row.key}
                    data-index={row.index}
                    ref={virtualizer.measureElement}
                    className="chat-virtual-row"
                    style={{ transform: `translateY(${row.start}px)` }}
                  >
                    {entry.kind === "turn" ? (
                      <TurnView workspaceId={workspaceId} sessionId={sessionId} turnId={entry.turnId} />
                    ) : entry.kind === "hook" ? (
                      <HookRanRow hook={entry.update} />
                    ) : (
                      <p className="checkpoint-notice" role="status">
                        {vi.checkpoints.rewound(entry.update.checkpoint_id, vi.checkpoints.scope[entry.update.scope])}
                        {entry.update.rescue_checkpoint_id ? ` ${vi.checkpoints.rescue(entry.update.rescue_checkpoint_id)}` : ""}
                      </p>
                    )}
                  </div>
                );
              })}
            </div>
          )}
          {restoredFiles ? (
            <p className="checkpoint-notice" role="status">
              {vi.checkpoints.restored(restoredFiles.checkpointId)} {vi.checkpoints.rescue(restoredFiles.rescueId)}
            </p>
          ) : null}
          {compacting ? <div className="compaction-indicator">{vi.chat.compaction}</div> : null}
        </div>
        {!following && list.length > 0 ? (
          <button
            type="button"
            className="jump-bottom"
            data-testid="jump-bottom"
            onClick={jumpToBottom}
          >
            <ArrowDown size={14} aria-hidden="true" />
            {vi.chat.scrollToBottom}
          </button>
        ) : null}
      </div>
    </>
  );
}

export function ChatPanel({
  workspaceId,
  sessionId,
  active = true,
}: {
  workspaceId: string;
  sessionId: string;
  active?: boolean;
}) {
  // A string selector keeps ChatPanel from re-rendering on every streamed chunk
  // (turn records are cloned per update); only turn ids and start seqs matter here.
  const turnKeys = useSessionStore(
    (state) =>
      state.sessions[sessionId]?.turns
        .map((turn) => `${turn.turnId}\t${turn.startedSeq}`)
        .join("\n") ?? "",
  );
  const mode = useSessionStore((state) => composerMode(state.sessions[sessionId]));
  const todo = useSessionStore((state) => state.sessions[sessionId]?.todo);
  const streaming = useSessionStore(
    (state) => state.sessions[sessionId]?.currentTurnId !== undefined,
  );
  const isSharedVm = useSessionStore((state) => Boolean(state.sessions[sessionId]?.sharedVm));
  const fallbackNotice = useSessionStore((state) => state.sessions[sessionId]?.fallbackNotice);
  const summarySharedVm = useWorkspaceStore((state) =>
    Boolean(
      state.workspaces[workspaceId]?.sessions.find((entry) => entry.session_id === sessionId)
        ?.shared_vm,
    ),
  );
  const sharedVm = isSharedVm || summarySharedVm;
  const vmStatusHook = useVmStatus(active ? sessionId : null);
  const hasVm =
    sharedVm || (vmStatusHook.status !== undefined && vmStatusHook.status.state !== "not_created");
  const [layoutOverride, setLayoutOverride] = useState<SessionLayout | undefined>(undefined);

  useEffect(() => {
    setLayoutOverride(undefined);
  }, [sessionId]);

  useEffect(() => {
    try {
      void useSessionStore
        .getState()
        .loadHistory(sessionId, historyLoader(activeHost(), sessionId), true)
        .catch(() => {});
    } catch {
      // Runtime host is not ready yet; the tab is restored later.
    }
  }, [sessionId]);

  const layout: SessionLayout =
    layoutOverride ?? (mode === "autonomous" || hasVm ? "workbench" : "chat");
  const turnCount = turnKeys.length === 0 ? 0 : turnKeys.split("\n").length;

  return (
    <section
      className={`chat-panel${layout === "workbench" ? " is-workbench" : ""}`}
      aria-label={vi.chat.ariaLabel}
    >
      <ChatTopBar
        workspaceId={workspaceId}
        sessionId={sessionId}
        turnCount={turnCount}
        layout={layout}
        onLayoutChange={setLayoutOverride}
      />
      {fallbackNotice ? (
        <div className="vm-fallback-banner" role="status" data-testid="vm-fallback-notice">
          <span className="vm-fallback-banner-body">
            <AlertTriangle size={14} aria-hidden="true" />
            <span>{fallbackNotice}</span>
          </span>
          <button
            type="button"
            className="ghost small"
            aria-label={vmText.fallbackDismiss}
            onClick={() => useSessionStore.getState().clearFallbackNotice(sessionId)}
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      ) : null}
      {layout === "workbench" ? (
        <SessionWorkbench
          workspaceId={workspaceId}
          sessionId={sessionId}
          active={active}
          turnCount={turnCount}
          vmStatusHook={vmStatusHook}
          sharedVm={sharedVm}
          renderChatStream={() => (
            <ChatStream
              workspaceId={workspaceId}
              sessionId={sessionId}
              turnKeys={turnKeys}
            />
          )}
        />
      ) : (
        <>
          <ChatStream
            workspaceId={workspaceId}
            sessionId={sessionId}
            turnKeys={turnKeys}
          />
          <div className="chat-dock">
            {todo && todo.length > 0 && streaming ? <TodoList items={todo} /> : null}
            <Composer sessionId={sessionId} workspaceId={workspaceId} />
          </div>
        </>
      )}
    </section>
  );
}
