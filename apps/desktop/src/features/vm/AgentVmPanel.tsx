import { useEffect, useState } from "react";
import type { AgentVmStatusResult } from "../../generated/protocol";
import { agentVmText } from "./agentVmText";
import { formatBytes } from "./useVmStatus";
import { useAgentVmStatus } from "./useAgentVmStatus";
import { VCPU_OPTIONS } from "./VmSessionFields";
import "./vm.css";

const GIB = 1024 * 1024 * 1024;

function stateLabel(state: AgentVmStatusResult["state"]): string {
  if (state === "running") return agentVmText.running;
  if (state === "stopped") return agentVmText.stopped;
  if (state === "not_created") return agentVmText.notCreated;
  return agentVmText.otherState;
}

function templateStatusText(status: AgentVmStatusResult | undefined): string {
  if (!status || status.template_state === "missing") return agentVmText.templateMissing;
  if (status.template_state === "building") {
    return agentVmText.templateBuilding(status.message ?? "");
  }
  if (status.template_state === "ready") {
    return agentVmText.templateReady(status.template_version ?? "");
  }
  return agentVmText.templateFailed(status.message ?? "");
}

/** Phần "Máy ảo dùng chung" (G7 P3): trạng thái, điều khiển, tài nguyên, đĩa, phiên và template. */
export function AgentVmPanel() {
  const vm = useAgentVmStatus();
  const status = vm.status;
  const [vcpu, setVcpu] = useState(2);
  const [ramGib, setRamGib] = useState(4);
  const [diskGib, setDiskGib] = useState(32);

  useEffect(() => {
    if (!status) return;
    setVcpu(status.processors);
    setRamGib(Math.max(1, Math.round(status.memory_mib / 1024)));
    setDiskGib(status.disk_gib);
  }, [status?.processors, status?.memory_mib, status?.disk_gib]);

  if (!status) {
    return (
      <div className="vm-panel" data-testid="agent-vm-panel">
        <h4 className="info-section-title">{agentVmText.title}</h4>
        {vm.error ? (
          <p className="error-text" role="alert">
            {agentVmText.loadError}: {vm.error}
          </p>
        ) : (
          <p className="muted">…</p>
        )}
      </div>
    );
  }

  const running = status.state === "running";
  const totalBytes = status.disk_total_bytes ?? status.disk_gib * GIB;
  const freeBytes = status.disk_free_bytes ?? 0;
  const usedBytes = Math.max(0, totalBytes - freeBytes);
  const usedPercent = totalBytes > 0 ? Math.min(100, (usedBytes * 100) / totalBytes) : 0;
  const lowDisk = totalBytes > 0 && freeBytes * 100 < totalBytes * 15;
  const sessions = status.sessions ?? [];
  const templateBusy = status.template_state === "building" || vm.busy;

  return (
    <div className="vm-panel" data-testid="agent-vm-panel">
      <h4 className="info-section-title">{agentVmText.title}</h4>
      <p className="vm-state-line">
        <span className={`vm-state-chip vm-state-${status.state}`}>
          {stateLabel(status.state)}
        </span>
        <span className="muted">{status.name}</span>
        {status.pid !== undefined ? <span className="muted">{agentVmText.pid(status.pid)}</span> : null}
        {status.boot_id ? (
          <span className="muted" title={status.boot_id}>
            {agentVmText.bootId(status.boot_id)}
          </span>
        ) : null}
      </p>
      {status.message ? (
        <p className="error-text" role="alert">
          {status.message}
        </p>
      ) : null}

      <dl className="vm-metrics">
        <div>
          <dt>{agentVmText.vcpu}</dt>
          <dd>
            {status.online_processors !== undefined
              ? `${status.online_processors} / ${status.processors}`
              : status.processors}
          </dd>
        </div>
        <div>
          <dt>{agentVmText.ram}</dt>
          <dd>
            {status.mem_total_mib !== undefined
              ? `${((status.mem_total_mib ?? 0) / 1024).toFixed(0)} GiB / còn ${(
                  (status.mem_available_mib ?? 0) / 1024
                ).toFixed(1)} GiB`
              : `${(status.memory_mib / 1024).toFixed(0)} GiB`}
          </dd>
        </div>
        <div>
          <dt>{agentVmText.disk}</dt>
          <dd>{status.disk_gib} GiB</dd>
        </div>
        {status.uptime_s !== undefined ? (
          <div>
            <dt>{agentVmText.uptime}</dt>
            <dd>{status.uptime_s} s</dd>
          </div>
        ) : null}
      </dl>

      <div className="vm-actions">
        <button
          type="button"
          className="small"
          data-testid="agent-vm-start"
          disabled={vm.busy || running}
          onClick={() => void vm.start()}
        >
          {agentVmText.start}
        </button>
        <button
          type="button"
          className="small"
          data-testid="agent-vm-stop"
          disabled={vm.busy || !running}
          onClick={() => void vm.stop()}
        >
          {agentVmText.stop}
        </button>
      </div>

      <div className="vm-resize">
        <h5>{agentVmText.title}</h5>
        <div className="vm-resize-grid">
          <label className="vm-field">
            <span className="vm-field-label">{agentVmText.vcpu}</span>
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
            <span className="vm-field-label">{agentVmText.ramGib}</span>
            <input
              className="vm-input vm-input-num"
              type="number"
              min={1}
              max={64}
              value={ramGib}
              onChange={(e) => setRamGib(Number(e.target.value))}
            />
          </label>
        </div>
        <button
          type="button"
          className="small"
          data-testid="agent-vm-apply-resources"
          disabled={vm.busy || (vcpu === status.processors && ramGib * 1024 === status.memory_mib)}
          onClick={() => void vm.setResources(vcpu, ramGib * 1024)}
        >
          {agentVmText.applyResources}
        </button>
      </div>

      <div className="vm-shared-disk" data-testid="agent-vm-disk">
        <h5>{agentVmText.disk}</h5>
        <div
          className="vm-disk-bar"
          role="progressbar"
          aria-label={agentVmText.disk}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(usedPercent)}
        >
          <span
            className={lowDisk ? "vm-disk-used is-low" : "vm-disk-used"}
            style={{ width: `${usedPercent}%` }}
          />
        </div>
        <p className="muted vm-note">
          {agentVmText.diskUsage(
            formatBytes(usedBytes),
            formatBytes(totalBytes),
            formatBytes(freeBytes),
          )}
        </p>
        {lowDisk ? (
          <p className="error-text" role="alert">
            {agentVmText.diskLow}
          </p>
        ) : null}
        <div className="vm-resize-grid">
          <label className="vm-field">
            <span className="vm-field-label">{agentVmText.resizeDisk}</span>
            <input
              className="vm-input vm-input-num"
              type="number"
              min={status.disk_gib}
              max={1024}
              value={diskGib}
              onChange={(e) => setDiskGib(Number(e.target.value))}
            />
          </label>
          <button
            type="button"
            className="small"
            data-testid="agent-vm-resize-disk"
            disabled={vm.busy || !Number.isFinite(diskGib) || diskGib <= status.disk_gib}
            onClick={() => void vm.resizeDisk(diskGib)}
          >
            {agentVmText.applyResize}
          </button>
        </div>
      </div>

      <div className="vm-log" data-testid="agent-vm-template">
        <h5>{agentVmText.template}</h5>
        <p className="muted vm-note" role="status">
          {templateStatusText(status)}
        </p>
        <button
          type="button"
          className="small"
          data-testid="agent-vm-build-template"
          disabled={templateBusy || status.template_ready}
          onClick={() => void vm.buildTemplate()}
        >
          {agentVmText.buildTemplate}
        </button>
      </div>

      <div className="vm-shared-sessions" data-testid="agent-vm-sessions">
        <h5>{agentVmText.sessions}</h5>
        {sessions.length === 0 ? (
          <p className="muted vm-note">{agentVmText.noSessions}</p>
        ) : (
          <table className="vm-sessions-table">
            <thead>
              <tr>
                <th>{agentVmText.sessionId}</th>
                <th>{agentVmText.sessionSize}</th>
              </tr>
            </thead>
            <tbody>
              {sessions.map((session) => (
                <tr key={session.session_id}>
                  <td>
                    <span className="file-path" title={session.session_id}>
                      {session.session_id}
                    </span>
                  </td>
                  <td>{formatBytes(session.used_bytes)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      {vm.error ? (
        <p className="error-text" role="alert">
          {agentVmText.actionError}: {vm.error}
        </p>
      ) : null}
      {vm.busy ? <p className="muted">{agentVmText.acting}</p> : null}
    </div>
  );
}
