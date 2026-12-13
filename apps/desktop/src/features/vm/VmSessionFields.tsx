import { useState } from "react";
import type { VmNetworkPreset } from "./useVmStatus";
import { vmText } from "./vmText";
import "./vm.css";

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
    <div className="vm-fields">
      <label>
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
        />{" "}
        {vmText.executionVm}
      </label>
      {open ? (
        <div className="vm-fields-body">
          <p className="muted">{vmText.executionHost} — {vmText.executionVm}</p>
          <label>
            {vmText.preset}
            <select
              value={value.preset}
              onChange={(e) =>
                onChange({ ...value, preset: e.target.value as VmNetworkPreset })
              }
            >
              <option value="default">{vmText.presetDefault}</option>
              <option value="proxy_only">{vmText.presetProxyOnly}</option>
              <option value="offline">{vmText.presetOffline}</option>
            </select>
          </label>
          <label>
            {vmText.vcpu}
            <input
              type="number"
              min={1}
              max={64}
              value={value.processors}
              onChange={(e) =>
                onChange({ ...value, processors: Number(e.target.value) })
              }
            />
          </label>
          <label>
            {vmText.ramGib}
            <input
              type="number"
              min={1}
              max={256}
              value={Math.round(value.ramMib / 1024)}
              onChange={(e) =>
                onChange({ ...value, ramMib: Number(e.target.value) * 1024 })
              }
            />
          </label>
          <label>
            {vmText.scratchGib}
            <input
              type="number"
              min={1}
              max={1024}
              value={value.scratchGib}
              onChange={(e) =>
                onChange({ ...value, scratchGib: Number(e.target.value) })
              }
            />
          </label>
          <label>
            <input
              type="checkbox"
              checked={value.rootWorkload}
              onChange={(e) =>
                onChange({ ...value, rootWorkload: e.target.checked })
              }
            />{" "}
            {vmText.rootWorkload}
          </label>
          {value.rootWorkload ? <p className="muted">{vmText.rootWorkloadHint}</p> : null}
        </div>
      ) : null}
    </div>
  );
}
