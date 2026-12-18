import { ShieldAlert } from "lucide-react";
import { useState } from "react";
import { Select, type SelectOption } from "../../ui/Select";
import type { VmNetworkPreset } from "./useVmStatus";
import { vmText } from "./vmText";
import "./vm.css";

const PRESET_OPTIONS: SelectOption<VmNetworkPreset>[] = [
  { value: "default", label: vmText.presetDefault, tone: "accent" },
  { value: "proxy_only", label: vmText.presetProxyOnly, tone: "warn" },
  { value: "offline", label: vmText.presetOffline, tone: "muted" },
];

export interface VmSessionChoice {
  execution: "host" | "vm";
  preset: VmNetworkPreset;
  rootWorkload: boolean;
  processors: number;
  ramMib: number;
  scratchGib: number;
}

export const defaultVmSessionChoice: VmSessionChoice = {
  execution: "host",
  preset: "default",
  rootWorkload: false,
  processors: 2,
  ramMib: 4096,
  scratchGib: 8,
};

/**
 * Trường chọn thực thi khi tạo phiên (G6 đợt V3). Gắn ở màn hình chào
 * (Welcome, placement="welcome"); các nút tạo nhanh khác giữ mặc định host.
 */
export function VmSessionFields({
  value,
  onChange,
}: {
  value: VmSessionChoice;
  onChange: (next: VmSessionChoice) => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className={`vm-fields${open ? " is-open" : ""}`}>
      <label className="vm-toggle-row">
        <input
          type="checkbox"
          checked={open}
          onChange={(e) => {
            setOpen(e.target.checked);
            onChange({
              ...value,
              execution: e.target.checked ? "vm" : "host",
            });
          }}
        />
        <span>{vmText.executionVm}</span>
      </label>
      {open ? (
        <div className="vm-fields-card">
          <VmSpecFields value={value} onChange={onChange} />
        </div>
      ) : null}
    </div>
  );
}

/** Các trường cấu hình máy ảo (mạng, vCPU, RAM, scratch, root) dùng chung. */
export function VmSpecFields({
  value,
  onChange,
}: {
  value: VmSessionChoice;
  onChange: (next: VmSessionChoice) => void;
}) {
  const ramGib = Math.max(1, Math.round(value.ramMib / 1024));
  return (
    <div className="vm-fields-body">
      <label className="vm-field">
        <span className="vm-field-label">{vmText.preset}</span>
        <Select<VmNetworkPreset>
          value={value.preset}
          options={PRESET_OPTIONS}
          onChange={(preset) => onChange({ ...value, preset })}
        />
      </label>

      <div className="vm-resource-grid">
        <label className="vm-field">
          <span className="vm-field-label">{vmText.vcpu}</span>
          <input
            className="vm-input vm-input-num"
            type="number"
            min={1}
            max={64}
            value={value.processors}
            onChange={(e) =>
              onChange({ ...value, processors: Number(e.target.value) })
            }
          />
        </label>
        <label className="vm-field">
          <span className="vm-field-label">{vmText.ramGib}</span>
          <input
            className="vm-input vm-input-num"
            type="number"
            min={1}
            max={256}
            value={ramGib}
            onChange={(e) =>
              onChange({ ...value, ramMib: Number(e.target.value) * 1024 })
            }
          />
        </label>
        <label className="vm-field">
          <span className="vm-field-label">{vmText.scratchGib}</span>
          <input
            className="vm-input vm-input-num"
            type="number"
            min={1}
            max={1024}
            value={value.scratchGib}
            onChange={(e) =>
              onChange({ ...value, scratchGib: Number(e.target.value) })
            }
          />
        </label>
      </div>

      <label className={`vm-root-toggle${value.rootWorkload ? " is-active" : ""}`}>
        <input
          type="checkbox"
          checked={value.rootWorkload}
          onChange={(e) =>
            onChange({ ...value, rootWorkload: e.target.checked })
          }
        />
        <span>{vmText.rootWorkload}</span>
      </label>

      {value.rootWorkload ? (
        <p className="vm-root-hint">
          <ShieldAlert size={13} aria-hidden="true" />
          <span>{vmText.rootWorkloadHint}</span>
        </p>
      ) : null}
    </div>
  );
}
