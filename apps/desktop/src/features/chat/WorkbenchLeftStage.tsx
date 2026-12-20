import {
  Activity,
  FolderSync,
  Hand,
  Loader2,
  MessageSquare,
  Monitor,
  MonitorOff,
  Play,
  ShieldAlert,
  Terminal,
  Tv,
  Undo2,
} from "lucide-react";
import { useState, type ReactNode } from "react";
import { useSessionStore, type PendingPermission } from "../../state/sessionStore";
import { useUiStore } from "../../state/uiStore";
import { PermissionCard } from "../permissions/PermissionCard";
import { useVmDisplay } from "../vm/useVmDisplay";
import type { VmStatusView } from "../vm/useVmStatus";
import { displayPhaseLabel } from "../vm/VmDisplayPanel";
import { VmScreen } from "../vm/VmScreen";
import { VmSyncView } from "../vm/VmSyncView";
import { VmTerminal } from "../vm/VmTerminal";
import { agentDot, describeAgentActivity, isAgentBusy } from "../vm/vmAgents";
import { vmText } from "../vm/vmText";
import { Composer } from "./Composer";
import { workbenchText } from "./workbenchText";

export type LeftStageTab = "display" | "chat" | "exec" | "terminal" | "sync";

export interface WorkbenchLeftStageProps {
  workspaceId: string;
  sessionId: string;
  vmStatus?: VmStatusView;
  vmError?: string;
  turnCount: number;
  renderChatStream: () => ReactNode;
}

function LiveDisplayViewport({
  sessionId,
  vmStatus,
  vmError,
  onSelectTab,
}: {
  sessionId: string;
  vmStatus?: VmStatusView;
  vmError?: string;
  onSelectTab: (tab: LeftStageTab) => void;
}) {
  const display = useVmDisplay(sessionId);
  const record = useSessionStore((state) => state.sessions[sessionId]);
  const activity = describeAgentActivity(record);
  const dot = agentDot(activity);
  const busy = isAgentBusy(activity);
  const vmState = vmStatus?.state ?? "not_created";
  const running = vmState === "running";
  const creating = vmState === "creating" || vmState === "attaching";
  const stopped = vmState === "stopped";
  const vmFailed = vmState === "error";
  const isHostOnly = vmState === "not_created";
  const displayActive = display.phase !== "idle";

  return (
    <div className="wb-display-shell" data-testid="wb-display-shell">
      <div className="wb-display-bar">
        <div className="wb-display-bar-left">
          <Tv size={14} className="wb-icon-accent" aria-hidden="true" />
          <span className="wb-display-bar-title">{workbenchText.monitorTitle}</span>
          <span
            className={`wb-status-pill wb-display-phase-${display.phase}`}
            role="status"
            data-testid="wb-display-status"
          >
            {displayActive ? displayPhaseLabel(display.phase) : workbenchText.monitorStatusIdle}
          </span>
          {display.guestConnected && displayActive ? (
            <span className="wb-micro-pill is-success" data-testid="wb-display-guest">
              {vmText.displayGuestConnected}
            </span>
          ) : null}
        </div>

        <div className="wb-display-bar-right">
          {displayActive ? (
            <>
              <div
                className="wb-segmented"
                role="group"
                aria-label={vmText.displayModeLabel}
              >
                <button
                  type="button"
                  className="wb-seg-btn"
                  aria-pressed={display.viewOnly}
                  data-testid="wb-display-viewonly"
                  onClick={() => display.setViewOnly(true)}
                >
                  {vmText.displayViewOnly}
                </button>
                <button
                  type="button"
                  className="wb-seg-btn"
                  aria-pressed={!display.viewOnly}
                  data-testid="wb-display-control"
                  onClick={() => display.setViewOnly(false)}
                >
                  {vmText.displayControl}
                </button>
              </div>

              {display.holder === "agent" ? (
                <button
                  type="button"
                  className="small wb-lease-btn"
                  data-testid="wb-display-take-control"
                  onClick={() => display.setLease("human")}
                >
                  <Hand size={12} aria-hidden="true" />
                  <span>{vmText.displayTakeControl}</span>
                </button>
              ) : (
                <button
                  type="button"
                  className="small wb-lease-btn is-human"
                  data-testid="wb-display-release-control"
                  onClick={() => display.setLease("agent")}
                >
                  <Undo2 size={12} aria-hidden="true" />
                  <span>{vmText.displayReleaseControl}</span>
                </button>
              )}

              <button
                type="button"
                className="ghost small"
                data-testid="wb-display-close"
                onClick={display.closeDisplay}
              >
                <MonitorOff size={12} aria-hidden="true" />
                <span>{vmText.displayClose}</span>
              </button>
            </>
          ) : running ? (
            <button
              type="button"
              className="primary small wb-open-display-btn"
              data-testid="wb-display-open"
              onClick={display.openDisplay}
            >
              <Play size={12} aria-hidden="true" />
              <span>{workbenchText.monitorOpenCta}</span>
            </button>
          ) : null}
        </div>
      </div>

      {displayActive ? (
        <div className="wb-display-lease-strip" data-testid="wb-display-lease">
          <span className="wb-lease-note">
            {display.holder === "agent"
              ? workbenchText.monitorLeaseAgent
              : workbenchText.monitorLeaseHuman}
          </span>
          {display.leaseError ? (
            <span className="error-text" role="alert">
              {`${vmText.displayLeaseFailed}: ${display.leaseError}`}
            </span>
          ) : null}
        </div>
      ) : null}

      <div className="wb-display-stage">
        {display.viewerActive ? (
          <div
            className="wb-display-canvas"
            ref={display.containerRef}
            data-testid="wb-display-viewer"
            aria-label={vmText.displayViewerLabel}
          />
        ) : null}

        {display.phase === "starting" && !display.viewerActive ? (
          <div className="wb-display-standby" role="status">
            <Loader2 size={28} className="tool-spin wb-standby-icon" aria-hidden="true" />
            <h4>{vmText.displayStarting}</h4>
            <p className="muted">{vmText.displayStartingNote}</p>
          </div>
        ) : null}

        {display.phase === "error" ? (
          <div className="wb-display-standby is-error" role="alert">
            <ShieldAlert size={26} className="wb-standby-icon" aria-hidden="true" />
            <h4>{vmText.displayError}</h4>
            <p className="error-text">
              {display.error ? `${vmText.displayFailed}: ${display.error}` : vmText.displayFailed}
            </p>
            <div className="wb-standby-actions">
              <button
                type="button"
                className="primary small"
                data-testid="wb-display-retry"
                onClick={display.openDisplay}
              >
                {vmText.displayRetry}
              </button>
              <button
                type="button"
                className="ghost small"
                onClick={() => onSelectTab("exec")}
              >
                {workbenchText.monitorSwitchExec}
              </button>
            </div>
          </div>
        ) : null}

        {!displayActive ? (
          <div className="wb-display-standby" data-testid="wb-display-standby" data-vm-state={vmState}>
            <div className="wb-standby-card">
              <div className="wb-standby-head">
                <span className={`wb-standby-glyph is-${vmState}`} aria-hidden="true">
                  {creating ? (
                    <Loader2 size={22} className="tool-spin" />
                  ) : (
                    <Monitor size={22} />
                  )}
                </span>
                <div className="wb-standby-titles">
                  <h4>
                    {running
                      ? workbenchText.monitorRunningStandbyTitle
                      : creating
                        ? workbenchText.monitorCreatingTitle
                        : stopped
                          ? workbenchText.monitorStoppedTitle
                          : vmFailed
                            ? workbenchText.monitorErrorTitle
                            : workbenchText.monitorHostTitle}
                  </h4>
                  <p className="muted">
                    {running
                      ? workbenchText.monitorRunningStandbyDesc
                      : creating
                        ? workbenchText.monitorCreatingDesc
                        : stopped
                          ? workbenchText.monitorStoppedDesc
                          : vmFailed
                            ? (vmStatus?.message ?? vmError ?? vmText.failed)
                            : workbenchText.monitorHostDesc}
                  </p>
                </div>
              </div>

              <div className="wb-standby-livebox">
                <div className="wb-standby-livebox-head">
                  <span className={`session-status-dot session-status-${dot}`} aria-hidden="true" />
                  <span className="wb-standby-live-label">
                    {workbenchText.monitorLiveActivityPrefix}
                  </span>
                  <span className={`wb-activity-chip${busy ? " is-busy" : ""}`}>
                    {activity.label}
                  </span>
                </div>
                <p className="wb-standby-live-detail">
                  {activity.detail ?? workbenchText.monitorNoActivity}
                </p>
                {activity.output ? (
                  <pre className="wb-standby-live-output">{activity.output}</pre>
                ) : null}
              </div>

              <div className="wb-standby-actions">
                {running ? (
                  <button
                    type="button"
                    className="primary small"
                    data-testid="wb-display-open-hero"
                    onClick={display.openDisplay}
                  >
                    <Play size={13} aria-hidden="true" />
                    <span>{workbenchText.monitorOpenCta}</span>
                  </button>
                ) : null}
                {isHostOnly ? (
                  <button
                    type="button"
                    className="primary small"
                    data-testid="wb-open-vm-sidebar"
                    onClick={() => useUiStore.getState().showActivity("vm")}
                  >
                    <Monitor size={13} aria-hidden="true" />
                    <span>{workbenchText.monitorOpenVmSidebar}</span>
                  </button>
                ) : null}
                <button
                  type="button"
                  className="ghost small"
                  onClick={() => onSelectTab("chat")}
                >
                  <MessageSquare size={13} aria-hidden="true" />
                  <span>{workbenchText.monitorSwitchChat}</span>
                </button>
                {!isHostOnly ? (
                  <>
                    <button
                      type="button"
                      className="ghost small"
                      onClick={() => onSelectTab("exec")}
                    >
                      <Activity size={13} aria-hidden="true" />
                      <span>{workbenchText.monitorSwitchExec}</span>
                    </button>
                    <button
                      type="button"
                      className="ghost small"
                      onClick={() => onSelectTab("terminal")}
                    >
                      <Terminal size={13} aria-hidden="true" />
                      <span>{workbenchText.monitorSwitchTerminal}</span>
                    </button>
                  </>
                ) : null}
              </div>
              {running ? <p className="muted wb-standby-footnote">{vmText.displayHint}</p> : null}
            </div>
          </div>
        ) : null}
      </div>
    </div>
  );
}

export function WorkbenchLeftStage({
  workspaceId,
  sessionId,
  vmStatus,
  vmError,
  turnCount,
  renderChatStream,
}: WorkbenchLeftStageProps) {
  const [stageTab, setStageTab] = useState<LeftStageTab>("display");
  const record = useSessionStore((state) => state.sessions[sessionId]);
  const permissionsMap = useSessionStore((state) => state.sessions[sessionId]?.permissions);
  const pendingPermissions = Object.values(permissionsMap ?? {}).filter(
    (entry): entry is PendingPermission => entry !== undefined,
  );
  const activity = describeAgentActivity(record);
  const dot = agentDot(activity);
  const busy = isAgentBusy(activity);
  const hasVm = vmStatus !== undefined && vmStatus.state !== "not_created";

  return (
    <section className="wb-left" data-testid="wb-left-stage">
      <div className="wb-stage-tabs" role="tablist" aria-label={workbenchText.stageTabsLabel}>
        <button
          type="button"
          role="tab"
          aria-selected={stageTab === "display"}
          className={`wb-stage-tab${stageTab === "display" ? " is-active" : ""}`}
          data-testid="wb-stage-tab-display"
          onClick={() => setStageTab("display")}
        >
          <Monitor size={13} aria-hidden="true" />
          <span>{workbenchText.stageDisplay}</span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={stageTab === "chat"}
          className={`wb-stage-tab${stageTab === "chat" ? " is-active" : ""}`}
          data-testid="wb-stage-tab-chat"
          onClick={() => setStageTab("chat")}
        >
          <MessageSquare size={13} aria-hidden="true" />
          <span>{workbenchText.stageChat}</span>
          {turnCount > 0 ? <span className="wb-tab-badge">{turnCount}</span> : null}
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={stageTab === "exec"}
          className={`wb-stage-tab${stageTab === "exec" ? " is-active" : ""}`}
          data-testid="wb-stage-tab-exec"
          onClick={() => setStageTab("exec")}
        >
          <Activity size={13} aria-hidden="true" />
          <span>{workbenchText.stageExec}</span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={stageTab === "terminal"}
          className={`wb-stage-tab${stageTab === "terminal" ? " is-active" : ""}`}
          data-testid="wb-stage-tab-terminal"
          onClick={() => setStageTab("terminal")}
        >
          <Terminal size={13} aria-hidden="true" />
          <span>{workbenchText.stageTerminal}</span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={stageTab === "sync"}
          className={`wb-stage-tab${stageTab === "sync" ? " is-active" : ""}`}
          data-testid="wb-stage-tab-sync"
          onClick={() => setStageTab("sync")}
        >
          <FolderSync size={13} aria-hidden="true" />
          <span>{workbenchText.stageSync}</span>
          {vmStatus?.conflicts?.length ? (
            <span className="wb-tab-badge is-warn">{vmStatus.conflicts.length}</span>
          ) : null}
        </button>
      </div>

      <div className="wb-stage-body">
        {/* Giữ cây noVNC không unmount khi người dùng chuyển tạm sang Hội thoại / Tệp đồng bộ */}
        <div
          className="wb-stage-panel"
          hidden={stageTab !== "display"}
          data-testid="wb-stage-panel-display"
        >
          <LiveDisplayViewport
            sessionId={sessionId}
            vmStatus={vmStatus}
            vmError={vmError}
            onSelectTab={setStageTab}
          />
        </div>

        {stageTab === "chat" ? (
          <div className="wb-stage-panel wb-stage-chat" data-testid="wb-stage-panel-chat">
            {renderChatStream()}
          </div>
        ) : null}

        {stageTab === "exec" ? (
          <div className="wb-stage-panel wb-stage-scroll" data-testid="wb-stage-panel-exec">
            {hasVm ? (
              <VmScreen sessionId={sessionId} />
            ) : (
              <div className="wb-stage-empty">
                <p className="muted">{workbenchText.monitorHostTitle}</p>
                <p className="muted">{workbenchText.monitorHostDesc}</p>
              </div>
            )}
          </div>
        ) : null}

        {stageTab === "terminal" ? (
          <div className="wb-stage-panel wb-stage-scroll" data-testid="wb-stage-panel-terminal">
            {hasVm ? (
              <VmTerminal sessionId={sessionId} />
            ) : (
              <div className="wb-stage-empty">
                <p className="muted">{workbenchText.monitorHostTitle}</p>
                <p className="muted">{workbenchText.monitorHostDesc}</p>
              </div>
            )}
          </div>
        ) : null}

        {stageTab === "sync" ? (
          <div className="wb-stage-panel wb-stage-scroll" data-testid="wb-stage-panel-sync">
            {hasVm ? (
              <VmSyncView sessionId={sessionId} />
            ) : (
              <div className="wb-stage-empty">
                <p className="muted">{workbenchText.monitorHostTitle}</p>
                <p className="muted">{workbenchText.monitorHostDesc}</p>
              </div>
            )}
          </div>
        ) : null}
      </div>

      {pendingPermissions.length > 0 && stageTab !== "chat" ? (
        <div className="wb-permission-banner" data-testid="wb-permission-banner">
          <div className="wb-permission-banner-head">
            <ShieldAlert size={13} aria-hidden="true" />
            <span>{workbenchText.monitorPendingPermission(pendingPermissions.length)}</span>
          </div>
          <div className="wb-permission-cards">
            {pendingPermissions.map((entry) => (
              <PermissionCard key={entry.request.request_id} request={entry.request} />
            ))}
          </div>
        </div>
      ) : null}

      <div className="wb-left-footer">
        <div className="wb-activity-ticker" data-testid="wb-activity-ticker" role="status">
          <span className={`session-status-dot session-status-${dot}`} aria-hidden="true" />
          <span className={`wb-ticker-label${busy ? " is-busy" : ""}`}>{activity.label}</span>
          {activity.detail ? (
            <span className="wb-ticker-detail" title={activity.detail}>
              {activity.detail}
            </span>
          ) : null}
          {stageTab !== "chat" ? (
            <button
              type="button"
              className="ghost small wb-ticker-jump"
              onClick={() => setStageTab("chat")}
            >
              {workbenchText.monitorViewChat}
            </button>
          ) : null}
        </div>
        <div className="wb-composer-wrap">
          <Composer sessionId={sessionId} workspaceId={workspaceId} />
        </div>
      </div>
    </section>
  );
}
