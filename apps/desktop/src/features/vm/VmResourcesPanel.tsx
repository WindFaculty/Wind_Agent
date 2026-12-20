import { useEffect, useState } from "react";
import { formatBytes } from "./useVmStatus";
import { vmText } from "./vmText";
import type { VmResourcesView } from "./useVmResources";
import "./vm.css";

export interface VmResourcesPanelProps {
  resources?: VmResourcesView;
  error?: string;
  busy: boolean;
  onSetVcpu(vcpu: number): void;
  onSetAutoscale(enabled: boolean): void;
  onSetMemory(memoryMib: number): void;
  onSetAutoscaleMemory(enabled: boolean): void;
}

/** Khu "Tài nguyên trực tiếp": đổi vCPU/RAM online không boot lại. */
export function VmResourcesPanel({
  resources,
  error,
  busy,
  onSetVcpu,
  onSetAutoscale,
  onSetMemory,
  onSetAutoscaleMemory,
}: VmResourcesPanelProps) {
  const max = Math.max(1, resources?.max_vcpu ?? 1);
  const online = resources?.online_vcpu;
  const [selected, setSelected] = useState<number>(online ?? max);
  const running = resources?.running ?? false;

  useEffect(() => {
    if (online !== undefined) setSelected(online);
  }, [online]);

  // Bước slider neo tại RAM boot và theo khối 128 MiB của guest hotplug.
  const memMin = Math.ceil(Math.max(1, resources?.mem_min_mib ?? 1) / 128) * 128;
  const memMax = Math.max(
    memMin,
    Math.floor((resources?.mem_capacity_mib ?? memMin) / 128) * 128,
  );
  const memCurrent = resources?.mem_target_mib ?? memMin;
  const [selectedMemory, setSelectedMemory] = useState<number>(memCurrent);

  useEffect(() => {
    setSelectedMemory(memCurrent);
  }, [memCurrent]);

  const clamped = Math.min(Math.max(selected, 1), max);
  const canApply = !busy && running && max > 1 && clamped !== online;
  const clampedMemory = Math.min(Math.max(selectedMemory, memMin), memMax);
  const canApplyMemory =
    !busy && running && memMax > memMin && clampedMemory !== memCurrent;

  const sharedDiskTotal = resources?.disk_total_bytes;
  const sharedDiskFree = resources?.disk_free_bytes;
  const sharedDiskUsed =
    sharedDiskTotal === undefined
      ? undefined
      : Math.max(0, sharedDiskTotal - (sharedDiskFree ?? 0));
  const sessionUsage = resources?.session_usage;
  const cpuLimit =
    sessionUsage === undefined
      ? undefined
      : sessionUsage.cpu_max_quota_us === undefined || sessionUsage.cpu_max_period_us <= 0
        ? vmText.liveSessionUnlimited
        : `${Math.round((sessionUsage.cpu_max_quota_us / sessionUsage.cpu_max_period_us) * 100)}%`;
  const memoryLimit =
    sessionUsage === undefined
      ? undefined
      : sessionUsage.memory_max_bytes === undefined
        ? vmText.liveSessionUnlimited
        : formatBytes(sessionUsage.memory_max_bytes);

  return (
    <div className="vm-resize vm-live-resources" data-testid="vm-live-resources">
      <h5>{vmText.liveResources}</h5>
      {error ? (
        <p className="error-text" role="alert">
          {vmText.resourcesFailed}: {error}
        </p>
      ) : null}
      <dl className="vm-metrics">
        <div>
          <dt>{vmText.liveVcpu}</dt>
          <dd>{vmText.liveVcpuValue(online, max)}</dd>
        </div>
        <div>
          <dt>{vmText.liveRam}</dt>
          <dd>{vmText.liveRamValue(resources?.mem_total_mib, resources?.mem_available_mib)}</dd>
        </div>
        <div>
          <dt>{vmText.liveMemory}</dt>
          <dd>{vmText.liveMemoryValue(memCurrent, memMin, memMax)}</dd>
        </div>
        {sharedDiskTotal !== undefined ? (
          <div>
            <dt>{vmText.liveDisk}</dt>
            <dd>
              {vmText.liveDiskValue(
                formatBytes(sharedDiskUsed),
                formatBytes(sharedDiskTotal),
                formatBytes(sharedDiskFree),
              )}
            </dd>
          </div>
        ) : null}
        {sessionUsage !== undefined ? (
          <>
            <div>
              <dt>{vmText.liveSessionUsage}</dt>
              <dd>
                {vmText.liveSessionUsageValue(
                  (sessionUsage.cpu_usage_usec / 1_000_000).toFixed(1),
                  formatBytes(sessionUsage.memory_bytes),
                )}
              </dd>
            </div>
            <div>
              <dt>{vmText.liveSessionLimits}</dt>
              <dd>
                {vmText.liveSessionLimitsValue(cpuLimit ?? "", memoryLimit ?? "")}
              </dd>
            </div>
          </>
        ) : null}
      </dl>
      <div className="vm-vcpu-row">
        <button
          type="button"
          className="small"
          aria-label={vmText.liveVcpuMinus}
          disabled={busy || !running || max <= 1 || clamped <= 1}
          onClick={() => setSelected(Math.max(1, clamped - 1))}
        >
          {"−"}
        </button>
        <input
          className="vm-range"
          type="range"
          aria-label={vmText.liveVcpu}
          min={1}
          max={max}
          step={1}
          value={clamped}
          disabled={busy || !running || max <= 1}
          onChange={(event) => setSelected(Number(event.target.value))}
        />
        <button
          type="button"
          className="small"
          aria-label={vmText.liveVcpuPlus}
          disabled={busy || !running || max <= 1 || clamped >= max}
          onClick={() => setSelected(Math.min(max, clamped + 1))}
        >
          {"+"}
        </button>
        <button
          type="button"
          className="small"
          disabled={!canApply}
          onClick={() => onSetVcpu(clamped)}
        >
          {vmText.liveVcpuApply}
        </button>
      </div>
      <label className="vm-root-toggle">
        <input
          type="checkbox"
          checked={resources?.autoscale_cpu ?? false}
          disabled={busy || !resources}
          onChange={(event) => onSetAutoscale(event.target.checked)}
        />
        <span>{vmText.autoscaleCpu}</span>
      </label>
      {resources?.autoscale_cpu ? (
        <p className="muted vm-note">{vmText.autoscaleManualHint}</p>
      ) : null}
      <div className="vm-vcpu-row vm-memory-row">
        <span className="muted vm-memory-pick">
          {vmText.liveMemoryPickValue(clampedMemory)}
        </span>
        <input
          className="vm-range"
          type="range"
          aria-label={vmText.liveMemoryPick}
          min={memMin}
          max={memMax}
          step={512}
          value={clampedMemory}
          disabled={busy || !running || memMax <= memMin}
          onChange={(event) => setSelectedMemory(Number(event.target.value))}
        />
        <button
          type="button"
          className="small"
          disabled={!canApplyMemory}
          onClick={() => onSetMemory(clampedMemory)}
        >
          {vmText.liveMemoryApply}
        </button>
      </div>
      <label className="vm-root-toggle">
        <input
          type="checkbox"
          checked={resources?.autoscale_memory ?? false}
          disabled={busy || !resources}
          onChange={(event) => onSetAutoscaleMemory(event.target.checked)}
        />
        <span>{vmText.autoscaleMemory}</span>
      </label>
      {resources?.autoscale_memory ? (
        <p className="muted vm-note">{vmText.autoscaleMemoryManualHint}</p>
      ) : null}
      <p className="muted vm-note">{vmText.liveRamNote}</p>
    </div>
  );
}
