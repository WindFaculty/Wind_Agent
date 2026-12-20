import { ShieldAlert } from "lucide-react";
import { useId, useState } from "react";
import type { SessionExecution } from "../../generated/protocol";
import { Select, type SelectOption } from "../../ui/Select";
import type { VmNetworkPreset } from "./useVmStatus";
import { useVmGuiTemplate } from "./useVmGuiTemplate";
import { VmGuiTemplateField } from "./VmGuiTemplateField";
import { vmText } from "./vmText";
import "./vm.css";

const PRESET_OPTIONS: SelectOption<VmNetworkPreset>[] = [
  { value: "default", label: vmText.presetDefault, tone: "accent" },
  { value: "proxy_only", label: vmText.presetProxyOnly, tone: "warn" },
  { value: "offline", label: vmText.presetOffline, tone: "muted" },
];

export interface VmSessionChoice {
  execution: SessionExecution;
  preset: VmNetworkPreset;
  rootWorkload: boolean;
  processors: number;
  ramMib: number;
  /** RAM tối đa (MiB) cho hotplug; 0 = để host tự tính theo RAM vật lý. */
  ramMaxMib: number;
  scratchGib: number;
  /** Bật desktop GUI + công cụ GUI cho agent (cần template GUI). */
  gui: boolean;
}

/** nvx chỉ nhận số vCPU tối đa 1/2/4/8; vCPU online có thể đổi trực tiếp sau. */
export const VCPU_OPTIONS = [1, 2, 4, 8] as const;

export const defaultVmSessionChoice: VmSessionChoice = {
  execution: "vm",
  preset: "default",
  rootWorkload: true,
  processors: 2,
  ramMib: 4096,
  ramMaxMib: 0,
  scratchGib: 8,
  gui: false,
};

/** Dựng giá trị mặc định của form tạo phiên theo `HostSettings.default_execution` (mặc định `vm`). */
export function defaultSessionChoiceFor(
  defaultExecution?: SessionExecution,
): VmSessionChoice {
  return {
    ...defaultVmSessionChoice,
    execution: defaultExecution ?? "vm",
  };
}

/**
 * Trường chọn môi trường chạy khi tạo phiên (G7 P7a · Q-G7-09).
 * Mặc định chọn Máy ảo dùng chung (`execution = vm`); có lựa chọn "Host tự động"
 * (`execution = host`, `host_permission_mode = auto`) cho tác vụ cần Windows.
 */
export function VmSessionFields({
  value,
  onChange,
}: {
  value: VmSessionChoice;
  onChange: (next: VmSessionChoice) => void;
}) {
  const [showAdvanced, setShowAdvanced] = useState(false);
  const groupName = useId();
  const isVm = value.execution === "vm";
  return (
    <div
      className={`vm-fields${isVm ? " is-open" : ""}`}
      role="radiogroup"
      aria-label={vmText.executionLabel}
      data-testid="session-execution-picker"
    >
      <div className="vm-mode-picker">
        <label className={`vm-mode-option${isVm ? " is-selected" : ""}`}>
          <input
            type="radio"
            name={groupName}
            value="vm"
            data-testid="session-execution-vm"
            checked={isVm}
            onChange={() => onChange({ ...value, execution: "vm" })}
          />
          <span className="vm-mode-option-copy">
            <strong>{vmText.executionVmDefault}</strong>
            <span>{vmText.executionVmHint}</span>
          </span>
        </label>
        <label className={`vm-mode-option${!isVm ? " is-selected" : ""}`}>
          <input
            type="radio"
            name={groupName}
            value="host"
            data-testid="session-execution-host"
            checked={!isVm}
            onChange={() => onChange({ ...value, execution: "host" })}
          />
          <span className="vm-mode-option-copy">
            <strong>{vmText.executionHostAuto}</strong>
            <span>{vmText.executionHostAutoHint}</span>
          </span>
        </label>
      </div>
      {isVm ? (
        <div className="vm-advanced-wrap">
          <button
            type="button"
            className="ghost small vm-advanced-toggle"
            aria-expanded={showAdvanced}
            onClick={() => setShowAdvanced((open) => !open)}
          >
            {vmText.vmAdvancedToggle}
          </button>
          {showAdvanced ? (
            <div className="vm-fields-card">
              <VmSpecFields value={value} onChange={onChange} />
            </div>
          ) : null}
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
  const guiTemplate = useVmGuiTemplate();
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
          <span className="vm-field-label">{vmText.vcpuMax}</span>
          <select
            className="vm-select"
            value={value.processors}
            onChange={(e) =>
              onChange({ ...value, processors: Number(e.target.value) })
            }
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
            onChange={(e) =>
              onChange({ ...value, ramMib: Number(e.target.value) * 1024 })
            }
          />
        </label>
        <label className="vm-field">
          <span className="vm-field-label">{vmText.ramMaxGib}</span>
          <input
            className="vm-input vm-input-num"
            type="number"
            min={1}
            max={256}
            placeholder={vmText.ramMaxAuto}
            value={value.ramMaxMib > 0 ? Math.round(value.ramMaxMib / 1024) : ""}
            onChange={(e) => {
              const gib = Number(e.target.value);
              onChange({
                ...value,
                ramMaxMib: Number.isFinite(gib) && gib > 0 ? Math.round(gib * 1024) : 0,
              });
            }}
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

      <VmGuiTemplateField
        gui={value.gui}
        onGuiChange={(gui) => onChange({ ...value, gui })}
        template={guiTemplate.template}
        error={guiTemplate.error}
        building={guiTemplate.busy}
        onBuild={() => void guiTemplate.build()}
      />
    </div>
  );
}
