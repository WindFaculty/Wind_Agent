// G6 V6-C · Tab "Tệp đồng bộ" của bảng máy ảo: tệp agent đã đổi trong máy ảo
// (bấm để xem diff với workspace) và nhật ký đồng bộ.
import { type ReactNode, useRef, useState } from "react";
import type { VmDiffResult, VmFileChange, VmSyncEntry } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";
import { formatBytes } from "./useVmStatus";
import {
  DIFF_MAX_LINES,
  changeKindLabel,
  diffLinePrefix,
  formatSyncDuration,
  formatSyncTime,
  syncDirectionLabel,
  syncTriggerLabel,
  unifiedDiff,
} from "./vmSync";
import { useVmSyncChanges, useVmSyncLog } from "./vmSyncHooks";
import { vmSyncText } from "./vmSyncText";
import "./vm.css";

type VmSyncChangesListProps = {
  files: VmFileChange[];
  selectedPath?: string;
  onSelect(path: string): void;
};

export function VmSyncChangesList({ files, selectedPath, onSelect }: VmSyncChangesListProps) {
  if (files.length === 0) {
    return <p className="muted vm-sync-empty">{vmSyncText.filesEmpty}</p>;
  }
  return (
    <ul className="vm-sync-list" data-testid="vm-sync-files">
      {files.map((file) => (
        <li key={file.path} className="vm-sync-item">
          <button
            type="button"
            className={`vm-sync-row${selectedPath === file.path ? " is-selected" : ""}`}
            data-testid="vm-sync-row"
            data-path={file.path}
            aria-pressed={selectedPath === file.path}
            onClick={() => onSelect(file.path)}
          >
            <span className={`vm-sync-badge vm-sync-badge-${file.change}`}>
              {changeKindLabel(file.change)}
            </span>
            <span className="vm-sync-path file-path" title={file.path}>
              {file.path}
            </span>
            {file.conflict ? <span className="vm-sync-conflict">{vmSyncText.conflict}</span> : null}
            <span className="vm-sync-size">{formatBytes(file.guest_size)}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}

type VmSyncDiffPanelProps = {
  path: string;
  diff?: VmDiffResult;
  loading: boolean;
  error?: string;
};

export function VmSyncDiffPanel({ path, diff, loading, error }: VmSyncDiffPanelProps) {
  let body: ReactNode;
  if (error) {
    body = (
      <p className="error-text" role="alert">
        {error}
      </p>
    );
  } else if (loading || !diff) {
    body = <p className="muted">{vmSyncText.diffLoading}</p>;
  } else if (diff.binary) {
    body = (
      <p className="muted" data-testid="vm-sync-diff-binary">
        {vmSyncText.binaryFile}
      </p>
    );
  } else if (diff.too_large) {
    body = (
      <p className="muted" data-testid="vm-sync-diff-too-large">
        {vmSyncText.tooLargeFile}
      </p>
    );
  } else if (diff.host_text === undefined && diff.guest_text === undefined) {
    body = (
      <p className="muted" data-testid="vm-sync-diff-missing">
        {vmSyncText.missingBoth}
      </p>
    );
  } else {
    const result = unifiedDiff(diff.host_text ?? "", diff.guest_text ?? "", DIFF_MAX_LINES);
    const note =
      diff.host_text === undefined
        ? vmSyncText.addedFile
        : diff.guest_text === undefined
          ? vmSyncText.deletedFile
          : vmSyncText.modifiedFile;
    body = (
      <>
        <p className="muted vm-sync-diff-note">
          {result.truncated ? `${note} ${vmSyncText.diffTruncated}` : note}
        </p>
        {result.lines.length === 0 ? (
          <p className="muted">{vmSyncText.diffEmpty}</p>
        ) : (
          <pre className="vm-sync-diff" data-testid="vm-sync-diff">
            {result.lines.map((line, index) => (
              <span key={index} className={`vm-sync-diff-line vm-sync-diff-${line.kind}`}>
                {line.kind === "skip"
                  ? vmSyncText.diffSkipped(line.skipped ?? 0)
                  : `${diffLinePrefix(line.kind)}${line.text}`}
                {"\n"}
              </span>
            ))}
          </pre>
        )}
      </>
    );
  }
  return (
    <section className="vm-sync-diff-panel" data-testid="vm-sync-diff-panel" data-path={path}>
      <h5 className="vm-sync-diff-title">{vmSyncText.diffTitle(path)}</h5>
      {body}
    </section>
  );
}

export function VmSyncLogList({ entries }: { entries: VmSyncEntry[] }) {
  if (entries.length === 0) {
    return <p className="muted vm-sync-empty">{vmSyncText.logEmpty}</p>;
  }
  return (
    <ul className="vm-sync-log" data-testid="vm-sync-log">
      {entries.map((entry, index) => (
        <li
          key={`${entry.at_ms}-${index}`}
          className={`vm-sync-log-row${entry.error ? " is-error" : ""}`}
          data-testid="vm-sync-log-row"
        >
          <span className="vm-sync-log-time">{formatSyncTime(Number(entry.at_ms))}</span>
          <span className="vm-sync-log-dir">{syncDirectionLabel(entry.direction)}</span>
          <span className="vm-sync-log-trigger">{syncTriggerLabel(entry.trigger)}</span>
          <span className="vm-sync-log-counts">
            {vmSyncText.logCounts(Number(entry.files_changed), Number(entry.files_deleted))}
          </span>
          {entry.conflicts && entry.conflicts.length > 0 ? (
            <span className="vm-sync-log-conflicts">
              {vmSyncText.logConflict(entry.conflicts.join(", "))}
            </span>
          ) : null}
          <span className="vm-sync-log-duration">
            {formatSyncDuration(Number(entry.duration_ms))}
          </span>
          {entry.error ? (
            <span className="vm-sync-log-error" role="alert">
              {vmSyncText.logError(entry.error)}
            </span>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

export function VmSyncView({ sessionId }: { sessionId: string }) {
  const changes = useVmSyncChanges(sessionId);
  const log = useVmSyncLog(sessionId);
  const [selectedPath, setSelectedPath] = useState<string | undefined>(undefined);
  const [diff, setDiff] = useState<VmDiffResult | undefined>(undefined);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | undefined>(undefined);
  const [actionError, setActionError] = useState<string | undefined>(undefined);
  const requestId = useRef(0);

  async function openDiff(path: string) {
    setSelectedPath(path);
    setDiff(undefined);
    setDiffError(undefined);
    setDiffLoading(true);
    const id = requestId.current + 1;
    requestId.current = id;
    try {
      const host = activeHost();
      const result = await host.call("vm/diff", { session_id: sessionId, path });
      if (requestId.current !== id) return;
      setDiff(result);
    } catch (e) {
      if (requestId.current !== id) return;
      setDiffError(e instanceof Error ? e.message : String(e));
    } finally {
      if (requestId.current === id) setDiffLoading(false);
    }
  }

  async function importChanges() {
    setBusy(true);
    setActionError(undefined);
    setNotice(undefined);
    try {
      const host = activeHost();
      const r = await host.call("vm/import", { session_id: sessionId });
      setNotice(
        vmSyncText.imported(Number(r.files_changed), Number(r.files_deleted)) +
          (r.conflicts && r.conflicts.length > 0
            ? ` ${vmSyncText.importConflicts(r.conflicts.join(", "))}`
            : ""),
      );
      changes.reload();
      log.reload();
    } catch (e) {
      setActionError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  const files = changes.files;
  const entries = log.entries;
  return (
    <div className="vm-sync" data-testid="vm-sync" data-session-id={sessionId}>
      <section className="vm-sync-section">
        <div className="vm-sync-head">
          <h4 className="info-section-title">{vmSyncText.filesTitle(files?.length ?? 0)}</h4>
          <button
            type="button"
            className="small vm-sync-import"
            data-testid="vm-sync-import"
            disabled={busy}
            onClick={() => void importChanges()}
          >
            {busy ? vmSyncText.importing : vmSyncText.importButton}
          </button>
        </div>
        <p className="muted vm-sync-hint">{vmSyncText.changesHint}</p>
        {changes.error ? (
          <div className="vm-sync-error" role="alert">
            <span className="error-text">{vmSyncText.filesFailed}</span>
            <button type="button" className="small" onClick={changes.reload}>
              {vmSyncText.retry}
            </button>
          </div>
        ) : null}
        {!files && !changes.error ? <p className="muted">{vmSyncText.filesLoading}</p> : null}
        {files ? (
          <VmSyncChangesList
            files={files}
            selectedPath={selectedPath}
            onSelect={(path) => void openDiff(path)}
          />
        ) : null}
        {selectedPath ? (
          <VmSyncDiffPanel
            path={selectedPath}
            diff={diff}
            loading={diffLoading}
            error={diffError}
          />
        ) : null}
        {notice ? (
          <p className="vm-sync-notice" role="status">
            {notice}
          </p>
        ) : null}
        {actionError ? (
          <p className="error-text" role="alert">
            {`${vmSyncText.importFailed}: ${actionError}`}
          </p>
        ) : null}
      </section>
      <section className="vm-sync-section">
        <h4 className="info-section-title">{vmSyncText.logTitle}</h4>
        {log.error ? (
          <div className="vm-sync-error" role="alert">
            <span className="error-text">{vmSyncText.logFailed}</span>
            <button type="button" className="small" onClick={log.reload}>
              {vmSyncText.retry}
            </button>
          </div>
        ) : null}
        {!entries && !log.error ? <p className="muted">{vmSyncText.logLoading}</p> : null}
        {entries ? <VmSyncLogList entries={entries} /> : null}
      </section>
    </div>
  );
}
