import { useState } from "react";
import { activeHost } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { Select, type SelectOption } from "../../ui/Select";
import { formatBytes, useVmStatus, type VmAction, type VmNetworkPreset } from "./useVmStatus";
import { AgentVmPanel } from "./AgentVmPanel";
import { agentVmText } from "./agentVmText";
import { VmDisplaySection } from "./VmDisplayPanel";
import { VmFeaturesList } from "./VmFeaturesList";
import { VmResourcesPanel } from "./VmResourcesPanel";
import { VmScreen } from "./VmScreen";
import { vmScreenText } from "./vmScreenText";
import { VmSyncView } from "./VmSyncView";
import { vmSyncText } from "./vmSyncText";
import { VmTerminal } from "./VmTerminal";
import { vmTerminalText } from "./vmTerminalText";
import { useVmResources } from "./useVmResources";
import { VCPU_OPTIONS } from "./VmSessionFields";
import { vmText } from "./vmText";
import "./vm.css";

function Sparkline({ values, max }: { values: number[]; max: number }) {
  if (values.length < 2) return null;
  const top = Math.max(max, ...values) * 1.1 || 1;
  const points = values
    .map((v, i) => {
      const x = (i / (values.length - 1)) * 100;
      const y = 22 - (v / top) * 20;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
  return (
    <svg
      className="vm-spark"
      viewBox="0 0 100 24"
      preserveAspectRatio="none"
      aria-hidden="true"
    >
      <polyline points={points} fill="none" />
    </svg>
  );
}

const PRESET_OPTIONS: SelectOption<VmNetworkPreset>[] = [
  { value: "default", label: vmText.presetDefault, tone: "accent" },
  { value: "proxy_only", label: vmText.presetProxyOnly, tone: "warn" },
  { value: "offline", label: vmText.presetOffline, tone: "muted" },
];

const STATE_LABEL: Record<string, string> = {
  creating: vmText.creating,
  running: vmText.running,
  stopped: vmText.stopped,
  attaching: vmText.attaching,
  error: vmText.error,
  not_created: vmText.not_created,
};

const PRESET_LABEL: Record<VmNetworkPreset, string> = {
  default: vmText.presetDefault,
  proxy_only: vmText.presetProxyOnly,
  offline: vmText.presetOffline,
};

type VmPanelView = "overview" | "shared" | "screen" | "terminal" | "sync";

const PANEL_VIEWS: { view: VmPanelView; label: string }[] = [
  { view: "overview", label: vmText.overviewTab },
  { view: "shared", label: agentVmText.tab },
  { view: "screen", label: vmScreenText.tab },
  { view: "terminal", label: vmTerminalText.tab },
  { view: "sync", label: vmSyncText.tab },
];

/** Bảng máy ảo của phiên, chia năm tab con: Tổng quan, Dùng chung, Màn hình, Terminal, Tệp đồng bộ. */
export function VmPanel({ sessionId }: { sessionId: string }) {
  const [view, setView] = useState<VmPanelView>("overview");
  return (
    <div className="vm-panel-shell">
      <div className="vm-panel-tabs" role="tablist" aria-label={vmText.title}>
        {PANEL_VIEWS.map((entry) => (
          <button key={entry.view} type="button" role="tab" aria-selected={view === entry.view}
            className={`vm-panel-tab${view === entry.view ? " is-active" : ""}`}
            data-testid={`vm-panel-tab-${entry.view}`} onClick={() => setView(entry.view)}>
            {entry.label}
          </button>
        ))}
      </div>
      {view === "overview" ? <VmOverview sessionId={sessionId} />
        : view === "shared" ? <AgentVmPanel />
          : view === "screen" ? <VmScreen sessionId={sessionId} />
            : view === "terminal" ? <VmTerminal sessionId={sessionId} />
              : <VmSyncView sessionId={sessionId} />}
    </div>
  );
}

function VmOverview({ sessionId }: { sessionId: string }) {
  const isSharedVm = useSessionStore((state) => Boolean(state.sessions[sessionId]?.sharedVm));
  const { status, error, cpuHistory, ramHistory, reload } = useVmStatus(sessionId);
  const {
    resources,
    error: resourcesError,
    reload: reloadResources,
  } = useVmResources(sessionId);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | undefined>(undefined);
  const [notice, setNotice] = useState<string | undefined>(undefined);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [showLog, setShowLog] = useState(false);
  const [logLines, setLogLines] = useState<string[]>([]);
  const [vcpu, setVcpu] = useState(2);
  const [ramGib, setRamGib] = useState(4);
  const [preset, setPreset] = useState<VmNetworkPreset>("default");

  async function act(run: VmAction, done?: (msg: string) => void) {
    setBusy(true);
    setActionError(undefined);
    try {
      await run();
      if (done) done("");
      reload();
      reloadResources();
    } catch (e) {
      setActionError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  if (error && !status) {
    return (
      <div className="vm-panel">
        <h4 className="info-section-title">{vmText.title}</h4>
        <p className="muted">{vmText.notCreated}</p>
        <p className="error-text" role="alert">{error}</p>
      </div>
    );
  }
  if (!status) {
    return (
      <div className="vm-panel">
        <h4 className="info-section-title">{vmText.title}</h4>
        <p className="muted">…</p>
      </div>
    );
  }

  const running = status.state === "running";
  const cpuNow = cpuHistory[cpuHistory.length - 1];
  const ramNow = ramHistory[ramHistory.length - 1];

  return (
    <div className="vm-panel">
      <h4 className="info-section-title">{vmText.title}</h4>
      <p className="vm-state-line">
        <span className={`vm-state-chip vm-state-${status.state}`}>
          {STATE_LABEL[status.state] ?? status.state}
        </span>
        {isSharedVm ? (
          <span className="vm-state-chip" data-testid="vm-panel-shared-badge">
            {agentVmText.sharedSessionBadge}
          </span>
        ) : null}
        {status.pid ? <span className="muted">pid {status.pid}</span> : null}
      </p>
      {status.message ? <p className="error-text" role="alert">{status.message}</p> : null}
      {status.state === "not_created" ? (
        <p className="muted">{vmText.notCreated}</p>
      ) : (
        <>
          <dl className="vm-metrics">
            <div>
              <dt>{vmText.cpu}</dt>
              <dd>
                {cpuNow !== undefined ? `${cpuNow.toFixed(1)}%` : "—"}
                <Sparkline values={cpuHistory} max={100} />
              </dd>
            </div>
            <div>
              <dt>{vmText.ram}</dt>
              <dd>
                {ramNow !== undefined ? formatBytes(ramNow) : "—"}
                <Sparkline values={ramHistory} max={ramNow ?? 0} />
              </dd>
            </div>
            <div>
              <dt>{vmText.scratch}</dt>
              <dd>{formatBytes(status.scratch_used_bytes)}</dd>
            </div>
            <div>
              <dt>{vmText.work}</dt>
              <dd>{formatBytes(status.work_used_bytes)}</dd>
            </div>
            <div>
              <dt>{vmText.preset}</dt>
              <dd>{PRESET_LABEL[status.preset]}</dd>
            </div>
            <div>
              <dt>{vmText.guest}</dt>
              <dd>{status.root ? vmText.rootOn : vmText.rootOff}</dd>
            </div>
          </dl>

          {status.conflicts?.length ? (
            <div className="vm-conflicts">
              <h5>{vmText.conflictsTitle}</h5>
              <ul>
                {status.conflicts.map((path) => (
                  <li key={path}>
                    <span className="file-path" title={path}>{path}</span>
                    <button
                      type="button"
                      className="small"
                      disabled={busy}
                      onClick={() =>
                        void act(async () => {
                          await activeHost().call("vm/resolve_conflict", {
                            session_id: sessionId,
                            path,
                            keep: "host",
                          });
                        })
                      }
                    >
                      Giữ bản host
                    </button>
                    <button
                      type="button"
                      className="small"
                      disabled={busy}
                      onClick={() =>
                        void act(async () => {
                          await activeHost().call("vm/resolve_conflict", {
                            session_id: sessionId,
                            path,
                            keep: "guest",
                          });
                        })
                      }
                    >
                      Giữ bản guest
                    </button>
                  </li>
                ))}
              </ul>
              <p className="muted">
                Nhập thay đổi sẽ tạo ChangeSet để xem diff và hoàn tác trong mục Thay đổi.
              </p>
            </div>
          ) : null}

          <div className="vm-actions">
            <button
              type="button"
              className="small"
              disabled={busy || !running}
              onClick={() =>
                void act(async () => {
                  await activeHost().call("vm/stop", { session_id: sessionId, force: false });
                })
              }
            >
              {vmText.stopGraceful}
            </button>
            <button
              type="button"
              className="small"
              disabled={busy || !running}
              onClick={() =>
                void act(async () => {
                  await activeHost().call("vm/kill", { session_id: sessionId });
                })
              }
            >
              {vmText.kill}
            </button>
            <button
              type="button"
              className="small"
              disabled={busy || !running}
              onClick={() =>
                void act(async () => {
                  const r = (await activeHost().call("vm/export", {
                    session_id: sessionId,
                  })) as unknown as { files_changed: number };
                  setNotice(vmText.exported(Number(r.files_changed)));
                })
              }
            >
              {vmText.exportChanges}
            </button>
            <button
              type="button"
              className="small"
              disabled={busy || !running}
              onClick={() =>
                void act(async () => {
                  const r = (await activeHost().call("vm/import", {
                    session_id: sessionId,
                  })) as unknown as {
                    files_changed: number;
                    files_deleted: number;
                    conflicts?: string[];
                  };
                  setNotice(
                    vmText.imported(Number(r.files_changed), Number(r.files_deleted)) +
                      (r.conflicts?.length
                        ? ` Xung đột (chưa ghi đè): ${r.conflicts.join(", ")}`
                        : ""),
                  );
                })
              }
            >
              {isSharedVm ? agentVmText.pullChanges : vmText.importChanges}
            </button>
            <button
              type="button"
              className="small"
              disabled={busy}
              onClick={() => {
                if (showLog) {
                  setShowLog(false);
                  return;
                }
                setShowLog(true);
                void act(async () => {
                  const r = (await activeHost().call("vm/log", {
                    session_id: sessionId,
                    tail_lines: 200,
                  })) as unknown as { lines: string[] };
                  setLogLines(r.lines ?? []);
                });
              }}
            >
              {showLog ? vmText.hideLog : vmText.log}
            </button>
          </div>

          {running ? <VmDisplaySection sessionId={sessionId} /> : null}

          <VmResourcesPanel
            resources={resources}
            error={resourcesError}
            busy={busy}
            onSetVcpu={(nextVcpu) =>
              void act(async () => {
                // Đặt tay là ghi đè có chủ đích: tắt tự co giãn để policy
                // không đổi lại số vCPU người dùng vừa chọn.
                await activeHost().call("vm/resources_set", {
                  session_id: sessionId,
                  vcpu: nextVcpu,
                  autoscale_cpu: false,
                });
              })
            }
            onSetAutoscale={(enabled) =>
              void act(async () => {
                await activeHost().call("vm/resources_set", {
                  session_id: sessionId,
                  autoscale_cpu: enabled,
                });
              })
            }
            onSetMemory={(memoryMib) =>
              void act(async () => {
                // Đặt RAM bằng tay là ghi đè có chủ đích: tắt tự co giãn RAM.
                await activeHost().call("vm/resources_set", {
                  session_id: sessionId,
                  memory_mib: memoryMib,
                  autoscale_memory: false,
                });
              })
            }
            onSetAutoscaleMemory={(enabled) =>
              void act(async () => {
                await activeHost().call("vm/resources_set", {
                  session_id: sessionId,
                  autoscale_memory: enabled,
                });
              })
            }
          />

          {isSharedVm ? null : (
            <div className="vm-resize">
              <h5>{vmText.resize}</h5>
              <div className="vm-resize-grid">
                <label className="vm-field">
                  <span className="vm-field-label">{vmText.vcpuMax}</span>
                  <select
                    className="vm-select"
                    value={vcpu}
                    onChange={(e) => setVcpu(Number(e.target.value))}
                  >
                    {VCPU_OPTIONS.map((option) => (
                      <option key={option} value={option}>
                        {option}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="vm-field">
                  <span className="vm-field-label">{vmText.ramGib}</span>
                  <input
                    className="vm-input vm-input-num"
                    type="number"
                    min={1}
                    max={256}
                    value={ramGib}
                    onChange={(e) => setRamGib(Number(e.target.value))}
                  />
                </label>
              </div>
              <button
                type="button"
                className="small"
                disabled={busy || !running}
                onClick={() =>
                  void act(async () => {
                    await activeHost().call("vm/resize", {
                      session_id: sessionId,
                      vcpu,
                      ram_mib: ramGib * 1024,
                    });
                  })
                }
              >
                {vmText.applyResize}
              </button>
              <label className="vm-field">
                <span className="vm-field-label">{vmText.preset}</span>
                <Select<VmNetworkPreset>
                  value={preset}
                  options={PRESET_OPTIONS}
                  onChange={setPreset}
                />
              </label>
              <button
                type="button"
                className="small"
                disabled={busy || !running || preset === status.preset}
                onClick={() =>
                  void act(async () => {
                    await activeHost().call("vm/set_network", {
                      session_id: sessionId,
                      preset,
                    });
                  })
                }
              >
                {vmText.applyNetwork}
              </button>
            </div>
          )}

          {showLog ? (
            <pre className="vm-log">{logLines.join("\n") || "…"}</pre>
          ) : null}
        </>
      )}

      <VmFeaturesList features={status.features} />

      <p className="muted vm-note">{vmText.guestNote}</p>
      {notice ? <p role="status">{notice}</p> : null}
      {actionError ? (
        <p className="error-text" role="alert">
          {vmText.failed}: {actionError}
        </p>
      ) : null}
      {busy ? <p className="muted">{vmText.acting}</p> : null}

      <div className="vm-danger">
        {!confirmingDelete ? (
          <button
            type="button"
            className="small"
            disabled={busy}
            onClick={() => setConfirmingDelete(true)}
          >
            {vmText.deleteVm}
          </button>
        ) : (
          <>
            <p className="error-text">{vmText.confirmDelete}</p>
            <label>
              <input type="checkbox" defaultChecked readOnly /> {vmText.deleteDataToo}
            </label>
            <button
              type="button"
              className="small"
              disabled={busy}
              onClick={() =>
                void act(async () => {
                  await activeHost().call("vm/delete", {
                    session_id: sessionId,
                    delete_data: true,
                  });
                  setConfirmingDelete(false);
                })
              }
            >
              {vmText.confirm}
            </button>
            <button
              type="button"
              className="small"
              disabled={busy}
              onClick={() => setConfirmingDelete(false)}
            >
              {vmText.cancel}
            </button>
          </>
        )}
      </div>
    </div>
  );
}
