import { useState } from "react";
import { formatBytes } from "./useVmStatus";
import {
  useVmOrphans,
  type VmOrphanKind,
  type VmOrphanView,
  type VmOrphansView,
} from "./useVmOrphans";
import { vmText } from "./vmText";

type OrphanKindLabelMap = Record<VmOrphanKind, string>;

const KIND_LABEL: OrphanKindLabelMap = {
  process: vmText.orphanKindProcess,
  session_dir: vmText.orphanKindSessionDir,
  temp_dir: vmText.orphanKindTempDir,
};

function orphanTarget(orphan: VmOrphanView): string {
  if (orphan.kind === "process") {
    const sessionId = orphan.session_id ?? vmText.orphansNone;
    const pid = orphan.pid ?? 0;
    return vmText.orphansConfirmProcess(sessionId, pid);
  }
  return vmText.orphansConfirmPath(orphan.path ?? vmText.orphansNone);
}

function orphanKey(orphan: VmOrphanView, index: number): string {
  return `${orphan.kind}-${orphan.session_id ?? ""}-${orphan.pid ?? ""}-${orphan.path ?? ""}-${index}`;
}

export interface VmOrphansPanelProps {
  result?: VmOrphansView;
  busy: boolean;
  error?: string;
  confirming: boolean;
  onScan(): void;
  onAskClean(): void;
  onCancelClean(): void;
  onClean(): void;
}

/** Bảng quét và dọn máy ảo mồ côi (chỉ xóa sau khi người dùng xác nhận). */
export function VmOrphansPanel({
  result,
  busy,
  error,
  confirming,
  onScan,
  onAskClean,
  onCancelClean,
  onClean,
}: VmOrphansPanelProps) {
  const orphans = result?.orphans ?? [];
  const pending = orphans.filter((orphan) => !orphan.cleaned);
  const cleanedCount = orphans.filter((orphan) => orphan.cleaned).length;
  const canClean = pending.length > 0 && !busy;

  return (
    <div className="vm-resize vm-orphans" data-testid="vm-orphans">
      <h5>{vmText.orphansTitle}</h5>
      <button
        type="button"
        className="small"
        disabled={busy}
        onClick={onScan}
        data-testid="vm-orphans-scan"
      >
        {busy ? vmText.orphansScanning : vmText.orphansScan}
      </button>
      {error ? (
        <p className="error-text" role="alert">
          {vmText.orphansFailed}: {error}
        </p>
      ) : null}
      {result ? (
        orphans.length === 0 ? (
          <>
            <p className="muted">{vmText.orphansEmpty}</p>
            {cleanedCount > 0 ? (
              <p role="status">
                {vmText.orphansCleaned(cleanedCount, formatBytes(result.freed_bytes))}
              </p>
            ) : null}
          </>
        ) : (
          <>
            <table className="vm-orphans-table">
              <thead>
                <tr>
                  <th>{vmText.orphansTableKind}</th>
                  <th>{vmText.orphansTableSession}</th>
                  <th>{vmText.orphansTablePath}</th>
                  <th>{vmText.orphansTableBytes}</th>
                  <th>{vmText.orphansTableReason}</th>
                  <th>{vmText.orphansTableCleaned}</th>
                </tr>
              </thead>
              <tbody>
                {orphans.map((orphan, index) => (
                  <tr
                    key={orphanKey(orphan, index)}
                    className={orphan.cleaned ? "is-cleaned" : undefined}
                  >
                    <td>{KIND_LABEL[orphan.kind]}</td>
                    <td>{orphan.session_id ?? vmText.orphansNone}</td>
                    <td className="file-path" title={orphan.path}>
                      {orphan.path ?? vmText.orphansNone}
                    </td>
                    <td>
                      {orphan.bytes === undefined
                        ? vmText.orphansNone
                        : formatBytes(orphan.bytes)}
                    </td>
                    <td>{orphan.reason}</td>
                    <td>{orphan.cleaned ? vmText.orphansTableCleaned : vmText.orphansNone}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {cleanedCount > 0 ? (
              <p role="status">
                {vmText.orphansCleaned(cleanedCount, formatBytes(result.freed_bytes))}
              </p>
            ) : null}
            {canClean && !confirming ? (
              <button type="button" className="small" onClick={onAskClean}>
                {vmText.orphansClean}
              </button>
            ) : null}
            {confirming ? (
              <div className="vm-conflicts" data-testid="vm-orphans-confirm">
                <p className="error-text">{vmText.orphansConfirmTitle}</p>
                <p className="muted">{vmText.orphansConfirmNote}</p>
                <ul>
                  {pending.map((orphan, index) => (
                    <li key={orphanKey(orphan, index)}>{orphanTarget(orphan)}</li>
                  ))}
                </ul>
                <button type="button" className="small" disabled={busy} onClick={onClean}>
                  {vmText.orphansConfirmApply}
                </button>
                <button
                  type="button"
                  className="small"
                  disabled={busy}
                  onClick={onCancelClean}
                >
                  {vmText.orphansConfirmCancel}
                </button>
              </div>
            ) : null}
            <p className="muted">{vmText.orphansDryNote}</p>
          </>
        )
      ) : null}
    </div>
  );
}

/** Khu quét/dọn máy ảo mồ côi đặt trong khung "Máy ảo". */
export function VmOrphansSection() {
  const { result, error, busy, scan, apply } = useVmOrphans();
  const [confirming, setConfirming] = useState(false);

  return (
    <VmOrphansPanel
      result={result}
      busy={busy}
      error={error}
      confirming={confirming}
      onScan={() => {
        setConfirming(false);
        void scan();
      }}
      onAskClean={() => setConfirming(true)}
      onCancelClean={() => setConfirming(false)}
      onClean={() => {
        void apply().then(() => setConfirming(false));
      }}
    />
  );
}
