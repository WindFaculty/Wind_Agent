import { ShieldAlert } from "lucide-react";
import { useState } from "react";
import type { VmGuiTemplateResult } from "../../generated/protocol";
import { formatBytes } from "./useVmStatus";
import { vmText } from "./vmText";
import "./vm.css";

/** Dòng trạng thái template GUI (Chưa có / Đang build / Sẵn sàng / Lỗi). */
export function guiTemplateStatusText(template: VmGuiTemplateResult | undefined): string {
  if (!template || template.state === "missing") return vmText.guiTemplateMissing;
  if (template.state === "building") {
    return vmText.guiTemplateBuilding(template.message ?? "");
  }
  if (template.state === "ready") {
    return vmText.guiTemplateReady(
      template.version ?? "",
      formatBytes(template.size_bytes),
    );
  }
  return vmText.guiTemplateFailed(template.message ?? "");
}

export interface VmGuiTemplateFieldProps {
  gui: boolean;
  onGuiChange: (value: boolean) => void;
  template: VmGuiTemplateResult | undefined;
  error?: string;
  building?: boolean;
  onBuild: () => void;
}

/** Ô chọn GUI cho agent + trạng thái/nút build template scratch GUI. */
export function VmGuiTemplateField({
  gui,
  onGuiChange,
  template,
  error,
  building,
  onBuild,
}: VmGuiTemplateFieldProps) {
  const [confirming, setConfirming] = useState(false);
  const ready = template?.state === "ready";
  const isBuilding = building === true || template?.state === "building";
  return (
    <div className="vm-gui-template" data-testid="vm-gui-template">
      <label className={`vm-root-toggle${gui ? " is-active" : ""}`}>
        <input
          type="checkbox"
          checked={gui}
          data-testid="vm-gui-enabled"
          onChange={(event) => onGuiChange(event.target.checked)}
        />
        <span>{vmText.guiEnabled}</span>
      </label>
      <div className="vm-gui-template-row">
        <span className="vm-field-label">{vmText.guiTemplateTitle}</span>
        <span
          className="vm-gui-template-status"
          role="status"
          data-testid="vm-gui-template-status"
        >
          {guiTemplateStatusText(template)}
        </span>
      </div>
      {error ? (
        <p className="error-text vm-note" role="alert">
          {error}
        </p>
      ) : null}
      {confirming ? (
        <div
          className="vm-gui-confirm"
          role="alertdialog"
          aria-label={vmText.guiTemplateBuild}
        >
          <p className="vm-note">{vmText.guiTemplateConfirm}</p>
          <div className="vm-actions">
            <button
              type="button"
              className="small"
              data-testid="vm-gui-template-confirm"
              onClick={() => {
                setConfirming(false);
                onBuild();
              }}
            >
              {vmText.guiTemplateConfirmYes}
            </button>
            <button
              type="button"
              className="small"
              data-testid="vm-gui-template-cancel"
              onClick={() => setConfirming(false)}
            >
              {vmText.guiTemplateConfirmNo}
            </button>
          </div>
        </div>
      ) : (
        <button
          type="button"
          className="small"
          data-testid="vm-gui-template-build"
          disabled={isBuilding}
          onClick={() => setConfirming(true)}
        >
          {vmText.guiTemplateBuild}
        </button>
      )}
      {gui && !ready ? (
        <p
          className="vm-root-hint"
          role="status"
          data-testid="vm-gui-session-warning"
        >
          <ShieldAlert size={13} aria-hidden="true" />
          <span>{vmText.guiSessionWarning}</span>
        </p>
      ) : null}
    </div>
  );
}
