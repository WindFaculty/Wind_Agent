import {
  AlertTriangle,
  ChevronDown,
  ChevronUp,
  Cpu,
  Download,
  HardDrive,
  MemoryStick,
  Monitor,
  Network,
  Server,
  Shield,
  SlidersHorizontal,
  Square,
} from "lucide-react";
import { useEffect, useState } from "react";
import { activeHost } from "../../state/runtime";
import { useUiStore } from "../../state/uiStore";
import { Select, type SelectOption } from "../../ui/Select";
import type { VmResourcesView } from "../vm/useVmResources";
import {
  formatBytes,
  type VmAction,
  type VmNetworkPreset,
  type VmStatusView,
} from "../vm/useVmStatus";
import { VmFeaturesList } from "../vm/VmFeaturesList";
import { VmResourcesPanel } from "../vm/VmResourcesPanel";
import { VCPU_OPTIONS } from "../vm/VmSessionFields";
import { agentVmText } from "../vm/agentVmText";
import { vmText } from "../vm/vmText";
import "../vm/vm.css";
import { workbenchText } from "./workbenchText";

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

const PRESET_OPTIONS: SelectOption<VmNetworkPreset>[] = [
  { value: "default", label: vmText.presetDefault, tone: "accent" },
  { value: "proxy_only", label: vmText.presetProxyOnly, tone: "warn" },
  { value: "offline", label: vmText.presetOffline, tone: "muted" },
];

function formatMibShort(mib: number | undefined): string {
  if (mib === undefined) return "—";
  if (mib < 1024) return `${Math.round(mib)} MiB`;
  const gib = mib / 1024;
  return `${gib >= 100 ? gib.toFixed(0) : gib.toFixed(1)} GiB`;
}

function MiniSparkline({ values, max }: { values: readonly number[]; max: number }) {
  if (values.length < 2) return null;
  const top = Math.max(max, ...values) * 1.1 || 1;
  const points = values
    .map((value, index) => {
      const x = (index / (values.length - 1)) * 44;
      const y = 14 - (value / top) * 12;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
  return (
    <svg
      className="wb-vm-spark"
      viewBox="0 0 44 16"
      preserveAspectRatio="none"
      aria-hidden="true"
    >
      <polyline points={points} fill="none" />
    </svg>
  );
}

export interface WorkbenchVmDockProps {
  sessionId: string;
  status?: VmStatusView;
  statusError?: string;
  cpuHistory: readonly number[];
  ramHistory: readonly number[];
  resources?: VmResourcesView;
  resourcesError?: string;
  sharedVm?: boolean;
  onReloadStatus: () => void;
  onReloadResources: () => void;
}

export function WorkbenchVmDock({
  sessionId,
  status,
  statusError,
  cpuHistory,
  ramHistory,
  resources,
  resourcesError,
  sharedVm,
  onReloadStatus,
  onReloadResources,
}: WorkbenchVmDockProps) {
  const [expanded, setExpanded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | undefined>(undefined);
  const [notice, setNotice] = useState<string | undefined>(undefined);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [showLog, setShowLog] = useState(false);
  const [logLines, setLogLines] = useState<string[]>([]);
  const [vcpu, setVcpu] = useState<number>(resources?.max_vcpu ?? 2);
  const [ramGib, setRamGib] = useState<number>(
    resources ? Math.max(1, Math.round(resources.mem_min_mib / 1024)) : 4,
  );
  const [preset, setPreset] = useState<VmNetworkPreset>(status?.preset ?? "default");

  useEffect(() => {
    if (resources?.max_vcpu !== undefined && resources.max_vcpu > 0) {
      setVcpu(resources.max_vcpu);
    }
    if (resources?.mem_min_mib !== undefined && resources.mem_min_mib > 0) {
      setRamGib(Math.max(1, Math.round(resources.mem_min_mib / 1024)));
    }
  }, [resources?.max_vcpu, resources?.mem_min_mib]);

  useEffect(() => {
    if (status?.preset) setPreset(status.preset);
  }, [status?.preset]);

  async function act(run: VmAction) {
    setBusy(true);
    setActionError(undefined);
    try {
      await run();
      onReloadStatus();
      onReloadResources();
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }

  const vmState = status?.state ?? "not_created";
  const running = vmState === "running";
  const hasVm = status !== undefined && vmState !== "not_created";
  const cpuNow = cpuHistory[cpuHistory.length - 1];
  const ramNow = ramHistory[ramHistory.length - 1];
  const conflictsCount = status?.conflicts?.length ?? 0;

  const guiFeatures = (status?.features ?? []).filter(
    (feature) => feature.name === "gui_tools" || feature.name === "display",
  );
  const guiLabel = guiFeatures.some((feature) => feature.active)
    ? workbenchText.vmBarGuiActive
    : guiFeatures.some((feature) => feature.supported)
      ? workbenchText.vmBarGuiReady
      : workbenchText.vmBarGuiOff;

  const guestUsedMib =
    resources?.mem_total_mib !== undefined && resources?.mem_available_mib !== undefined
      ? Math.max(0, resources.mem_total_mib - resources.mem_available_mib)
      : undefined;

  const ramSummary =
    guestUsedMib !== undefined && resources?.mem_total_mib !== undefined
      ? `${formatMibShort(guestUsedMib)} / ${formatMibShort(resources.mem_total_mib)}`
      : resources
        ? `${formatMibShort(resources.mem_target_mib)} / ${formatMibShort(resources.mem_capacity_mib)}`
        : formatBytes(ramNow);

  const vcpuSummary = resources
    ? vmText.liveVcpuValue(resources.online_vcpu, resources.max_vcpu)
    : "—";

  return (
    <section
      className={`wb-vm-dock${expanded ? " is-expanded" : ""}`}
      data-testid="wb-vm-dock"
      aria-label={workbenchText.vmBarAriaLabel}
    >
      {expanded ? (
        <div className="wb-vm-drawer" data-testid="wb-vm-drawer">
          {!hasVm ? (
            <div className="wb-vm-drawer-empty">
              <p className="muted">{vmText.notCreated}</p>
              {statusError ? (
                <p className="error-text" role="alert">
                  {statusError}
                </p>
              ) : null}
              <button
                type="button"
                className="primary small"
                onClick={() => useUiStore.getState().showActivity("vm")}
              >
                <Monitor size={13} aria-hidden="true" />
                <span>{workbenchText.monitorOpenVmSidebar}</span>
              </button>
            </div>
          ) : (
            <div className="wb-vm-drawer-grid">
              <div className="wb-vm-drawer-col">
                <h4 className="wb-vm-drawer-heading">{workbenchText.vmDrawerColResources}</h4>
                <VmResourcesPanel
                  resources={resources}
                  error={resourcesError}
                  busy={busy}
                  onSetVcpu={(nextVcpu) =>
                    void act(async () => {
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
              </div>

              <div className="wb-vm-drawer-col">
                <h4 className="wb-vm-drawer-heading">{workbenchText.vmDrawerColConfig}</h4>

                <div className="vm-resize">
                  <h5>{vmText.resize}</h5>
                  <div className="vm-resize-grid">
                    <label className="vm-field">
                      <span className="vm-field-label">{vmText.vcpuMax}</span>
                      <select
                        className="vm-select"
                        value={vcpu}
                        onChange={(event) => setVcpu(Number(event.target.value))}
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
                        onChange={(event) => setRamGib(Number(event.target.value))}
                      />
                    </label>
                  </div>
                  <div className="wb-vm-inline-row">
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
                  </div>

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

                <div className="vm-actions">
                  <button
                    type="button"
                    className="small"
                    disabled={busy || !running}
                    onClick={() =>
                      void act(async () => {
                        await activeHost().call("vm/stop", {
                          session_id: sessionId,
                          force: false,
                        });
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
                        const result = await activeHost().call("vm/export", {
                          session_id: sessionId,
                        });
                        setNotice(vmText.exported(Number(result.files_changed)));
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
                        const result = await activeHost().call("vm/import", {
                          session_id: sessionId,
                        });
                        setNotice(
                          vmText.imported(
                            Number(result.files_changed),
                            Number(result.files_deleted),
                          ),
                        );
                      })
                    }
                  >
                    {sharedVm ? agentVmText.pullChanges : vmText.importChanges}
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
                        const result = await activeHost().call("vm/log", {
                          session_id: sessionId,
                          tail_lines: 200,
                        });
                        setLogLines(result.lines ?? []);
                      });
                    }}
                  >
                    {showLog ? vmText.hideLog : vmText.log}
                  </button>
                </div>

                {status.conflicts && status.conflicts.length > 0 ? (
                  <div className="vm-conflicts">
                    <h5>{vmText.conflictsTitle}</h5>
                    <ul>
                      {status.conflicts.map((path) => (
                        <li key={path}>
                          <span className="file-path" title={path}>
                            {path}
                          </span>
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
                            {workbenchText.vmBarKeepHost}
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
                            {workbenchText.vmBarKeepGuest}
                          </button>
                        </li>
                      ))}
                    </ul>
                    <p className="muted vm-note">{workbenchText.vmBarConflictsHint}</p>
                  </div>
                ) : null}

                {notice ? (
                  <p className="wb-vm-notice" role="status">
                    {notice}
                  </p>
                ) : null}
                {actionError ? (
                  <p className="error-text" role="alert">
                    {`${vmText.failed}: ${actionError}`}
                  </p>
                ) : null}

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
                      <div className="wb-vm-inline-row">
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
                      </div>
                    </>
                  )}
                </div>
              </div>

              <div className="wb-vm-drawer-col">
                <h4 className="wb-vm-drawer-heading">{workbenchText.vmDrawerColCapabilities}</h4>
                <VmFeaturesList features={status.features} />
                {showLog ? (
                  <pre className="vm-log">{logLines.join("\n") || "…"}</pre>
                ) : null}
                <p className="muted vm-note">{vmText.guestNote}</p>
              </div>
            </div>
          )}
        </div>
      ) : null}

      {!expanded && (notice || actionError) ? (
        <div className="wb-vm-toast" role={actionError ? "alert" : "status"}>
          <span className={actionError ? "error-text" : "wb-vm-notice"}>
            {actionError ? `${vmText.failed}: ${actionError}` : notice}
          </span>
        </div>
      ) : null}

      <div className="wb-vm-bar" data-testid="wb-vm-bar">
        <div className="wb-vm-bar-items">
          <span className="wb-vm-bar-brand">
            <Server size={13} aria-hidden="true" />
            <span className={`vm-state-chip vm-state-${vmState}`}>
              {STATE_LABEL[vmState] ?? vmState}
            </span>
            {sharedVm ? (
              <span className="wb-vm-auto-pill" data-testid="vm-dock-shared-badge">
                {agentVmText.sharedSessionBadge}
              </span>
            ) : null}
            {status?.pid !== undefined ? (
              <span className="wb-vm-pid">{`PID ${status.pid}`}</span>
            ) : null}
          </span>

          {hasVm ? (
            <>
              <span className="wb-vm-metric" title={vmText.liveVcpu}>
                <Cpu size={12} aria-hidden="true" />
                <span className="wb-vm-metric-k">{workbenchText.vmBarVcpuLabel}</span>
                <strong>{vcpuSummary}</strong>
                {cpuNow !== undefined ? (
                  <span className="wb-vm-metric-sub">{`${cpuNow.toFixed(1)}%`}</span>
                ) : null}
                <MiniSparkline values={cpuHistory} max={100} />
                {resources?.autoscale_cpu ? (
                  <span className="wb-vm-auto-pill">{workbenchText.vmBarAutoChip}</span>
                ) : null}
              </span>

              <span className="wb-vm-metric" title={vmText.liveRam}>
                <MemoryStick size={12} aria-hidden="true" />
                <span className="wb-vm-metric-k">{workbenchText.vmBarRamLabel}</span>
                <strong>{ramSummary}</strong>
                {ramNow !== undefined ? (
                  <span className="wb-vm-metric-sub">
                    {`${workbenchText.vmBarHostRssLabel} ${formatBytes(ramNow)}`}
                  </span>
                ) : null}
                {resources?.autoscale_memory ? (
                  <span className="wb-vm-auto-pill">{workbenchText.vmBarAutoChip}</span>
                ) : null}
              </span>

              <span className="wb-vm-metric" title={vmText.scratch}>
                <HardDrive size={12} aria-hidden="true" />
                <span className="wb-vm-metric-k">{workbenchText.vmBarScratchLabel}</span>
                <strong>{formatBytes(status.scratch_used_bytes)}</strong>
                <span className="wb-vm-metric-sep" aria-hidden="true">
                  {"·"}
                </span>
                <span className="wb-vm-metric-k">{workbenchText.vmBarWorkLabel}</span>
                <strong>{formatBytes(status.work_used_bytes)}</strong>
              </span>

              <span className="wb-vm-metric" title={vmText.preset}>
                <Network size={12} aria-hidden="true" />
                <span className="wb-vm-metric-k">{workbenchText.vmBarNetworkLabel}</span>
                <strong>{PRESET_LABEL[status.preset]}</strong>
              </span>

              <span className="wb-vm-metric" title={vmText.guest}>
                <Shield size={12} aria-hidden="true" />
                <span className="wb-vm-metric-k">{workbenchText.vmBarRootLabel}</span>
                <strong>{status.root ? workbenchText.vmBarOn : workbenchText.vmBarOff}</strong>
              </span>

              <span className="wb-vm-metric">
                <Monitor size={12} aria-hidden="true" />
                <span className="wb-vm-metric-k">{workbenchText.vmBarGuiLabel}</span>
                <strong>{guiLabel}</strong>
              </span>

              {conflictsCount > 0 ? (
                <button
                  type="button"
                  className="wb-vm-conflict-pill"
                  onClick={() => setExpanded(true)}
                >
                  <AlertTriangle size={12} aria-hidden="true" />
                  <span>{workbenchText.vmBarConflicts(conflictsCount)}</span>
                </button>
              ) : null}
            </>
          ) : (
            <span className="muted wb-vm-not-created">
              {statusError ?? workbenchText.vmBarNotCreatedShort}
            </span>
          )}
        </div>

        <div className="wb-vm-bar-actions">
          {running ? (
            <>
              <button
                type="button"
                className="ghost small wb-vm-quick-btn"
                disabled={busy}
                title={sharedVm ? agentVmText.pullChanges : vmText.importChanges}
                data-testid="vm-dock-import-btn"
                onClick={() =>
                  void act(async () => {
                    const result = await activeHost().call("vm/import", {
                      session_id: sessionId,
                    });
                    setNotice(
                      vmText.imported(
                        Number(result.files_changed),
                        Number(result.files_deleted),
                      ),
                    );
                  })
                }
              >
                <Download size={12} aria-hidden="true" />
                <span>{sharedVm ? agentVmText.pullChanges : workbenchText.vmBarQuickImport}</span>
              </button>
              <button
                type="button"
                className="ghost small wb-vm-quick-btn"
                disabled={busy}
                title={vmText.stopGraceful}
                onClick={() =>
                  void act(async () => {
                    await activeHost().call("vm/stop", {
                      session_id: sessionId,
                      force: false,
                    });
                  })
                }
              >
                <Square size={11} aria-hidden="true" />
                <span>{workbenchText.vmBarQuickStop}</span>
              </button>
            </>
          ) : null}

          <button
            type="button"
            className={`small wb-vm-toggle-btn${expanded ? " is-active" : ""}`}
            data-testid="wb-vm-drawer-toggle"
            aria-expanded={expanded}
            onClick={() => setExpanded((value) => !value)}
          >
            <SlidersHorizontal size={12} aria-hidden="true" />
            <span>{expanded ? workbenchText.vmBarCollapse : workbenchText.vmBarExpand}</span>
            {expanded ? (
              <ChevronDown size={13} aria-hidden="true" />
            ) : (
              <ChevronUp size={13} aria-hidden="true" />
            )}
          </button>
        </div>
      </div>
    </section>
  );
}
