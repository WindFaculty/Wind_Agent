// G6 V6-A · Tab "Màn hình" của bảng máy ảo: output lệnh trực tiếp, can thiệp
// lệnh (hủy, stdin), tiến trình trong guest và console khởi động.
import { useEffect, useRef, useState, type FormEvent } from "react";
import type { VmExecInfo, VmProcess } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { formatBytes } from "./useVmStatus";
import { useVmConsole, useVmExecs, useVmProcesses } from "./useVmScreen";
import {
  formatDurationSeconds,
  formatElapsed,
  selectProcesses,
  toolOutputForCall,
} from "./vmScreenCore";
import { vmScreenText } from "./vmScreenText";
import "./vm.css";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Khung đầu ra dạng terminal của một lệnh; tự cuộn xuống cuối trừ khi người dùng cuộn lên. */
export function VmExecOutput({ output }: { output: string | undefined }) {
  const ref = useRef<HTMLPreElement>(null);
  const stick = useRef(true);

  useEffect(() => {
    const element = ref.current;
    if (!element || !stick.current) return;
    element.scrollTop = element.scrollHeight;
  }, [output]);

  if (output === undefined || output.length === 0) {
    return <p className="muted vm-screen-placeholder">{vmScreenText.outputPending}</p>;
  }
  return (
    <pre
      ref={ref}
      className="vm-screen-terminal"
      data-testid="vm-exec-output"
      aria-label={vmScreenText.outputLabel}
      tabIndex={0}
      onScroll={(event) => {
        const element = event.currentTarget;
        stick.current = element.scrollHeight - element.scrollTop - element.clientHeight <= 8;
      }}
    >
      {output}
    </pre>
  );
}

/** Một lệnh đang chạy trong guest: thông tin, terminal, hủy và stdin. */
export function VmExecCard({ sessionId, exec, output, now = Date.now() }: {
  sessionId: string;
  exec: VmExecInfo;
  output: string | undefined;
  now?: number;
}) {
  const [cancelling, setCancelling] = useState(false);
  const [cancelResult, setCancelResult] = useState<string | null>(null);
  const [cancelError, setCancelError] = useState<string | null>(null);
  const [line, setLine] = useState("");
  const [stdinBusy, setStdinBusy] = useState(false);
  const [stdinError, setStdinError] = useState<string | null>(null);
  const [stdinOpen, setStdinOpen] = useState(exec.stdin_open);
  const [fetchedOutput, setFetchedOutput] = useState<string | undefined>(undefined);
  const [outputLoading, setOutputLoading] = useState(false);
  const [outputError, setOutputError] = useState<string | null>(null);
  const [forgetting, setForgetting] = useState(false);
  const [forgetError, setForgetError] = useState<string | null>(null);
  const [forgotten, setForgotten] = useState(false);

  useEffect(() => {
    setStdinOpen(exec.stdin_open);
  }, [exec.stdin_open]);

  const detached = exec.detached === true;
  const exited = (exec.state ?? "running") === "exited";
  const subagent = exec.session_id !== sessionId;
  const stdinDisabled = stdinBusy || !stdinOpen;

  async function loadOutput() {
    if (outputLoading) return;
    setOutputLoading(true);
    setOutputError(null);
    try {
      const result = await activeHost().call("vm/exec_output", {
        session_id: sessionId,
        exec_id: exec.exec_id,
        max_bytes: 65536,
      });
      setFetchedOutput(result.text);
    } catch (e) {
      setOutputError(errorMessage(e));
    } finally {
      setOutputLoading(false);
    }
  }

  async function forget() {
    if (forgetting) return;
    setForgetting(true);
    setForgetError(null);
    try {
      await activeHost().call("vm/exec_forget", {
        session_id: sessionId,
        exec_id: exec.exec_id,
      });
      setForgotten(true);
    } catch (e) {
      setForgetError(errorMessage(e));
    } finally {
      setForgetting(false);
    }
  }

  async function cancel() {
    if (cancelling) return;
    setCancelling(true);
    setCancelError(null);
    try {
      const result = await activeHost().call("vm/exec_cancel", {
        session_id: sessionId,
        exec_id: exec.exec_id,
      });
      setCancelResult(
        result.cancelled ? vmScreenText.cancelDone : vmScreenText.cancelAlreadyEnded,
      );
    } catch (e) {
      setCancelError(`${vmScreenText.cancelFailed}: ${errorMessage(e)}`);
    } finally {
      setCancelling(false);
    }
  }

  async function sendStdin(data: string, close: boolean) {
    if (stdinBusy) return;
    setStdinBusy(true);
    setStdinError(null);
    try {
      const result = await activeHost().call("vm/exec_stdin", {
        session_id: sessionId,
        exec_id: exec.exec_id,
        data,
        ...(close ? { close: true } : {}),
      });
      setStdinOpen(result.stdin_open);
      if (!close) setLine("");
    } catch (e) {
      setStdinError(`${vmScreenText.stdinFailed}: ${errorMessage(e)}`);
    } finally {
      setStdinBusy(false);
    }
  }

  function submitLine(event: FormEvent) {
    event.preventDefault();
    if (stdinDisabled) return;
    const data = `${line}\n`;
    void sendStdin(data, false);
  }

  if (forgotten) return null;

  return (
    <article className="vm-screen-exec" data-testid="vm-exec" data-exec-id={exec.exec_id}>
      <div className="vm-screen-exec-head">
        <code className="vm-screen-command">{exec.command}</code>
        {subagent ? <span className="vm-screen-badge">{vmScreenText.subagent}</span> : null}
        {detached ? (
          <span className="vm-screen-badge vm-screen-badge-detached" data-testid="vm-exec-detached">
            {vmScreenText.detachedBadge}
          </span>
        ) : null}
      </div>

      <p className="vm-screen-exec-meta">
        <span>
          {vmScreenText.cwdLabel}: <code>{exec.cwd_guest}</code>
        </span>
        <span>{`${vmScreenText.elapsedLabel}: ${formatElapsed(Number(exec.started_ms), now)}`}</span>
        <span>
          {`${vmScreenText.callerLabel}: ${
            subagent ? vmScreenText.subagent : vmScreenText.mainSession
          }`}
        </span>
        {detached ? (
          <span className="vm-screen-detached-chip" data-testid="vm-exec-detached-state">
            {exited ? vmScreenText.detachedExited(exec.exit_code) : vmScreenText.detachedRunning}
          </span>
        ) : null}
      </p>

      {detached ? <p className="muted vm-screen-note">{vmScreenText.detachedNote}</p> : null}

      <VmExecOutput output={detached ? fetchedOutput : output} />

      {detached ? (
        <div className="vm-screen-detached-actions">
          <button
            type="button"
            className="small"
            data-testid="vm-exec-output-load"
            onClick={() => void loadOutput()}
            disabled={outputLoading}
          >
            {outputLoading ? vmScreenText.loadingOutput : vmScreenText.viewOutput}
          </button>
          {exited ? (
            <button
              type="button"
              className="small"
              data-testid="vm-exec-forget"
              onClick={() => void forget()}
              disabled={forgetting}
            >
              {forgetting ? vmScreenText.forgetting : vmScreenText.forgetExec}
            </button>
          ) : null}
        </div>
      ) : null}
      {outputError ? (
        <p className="error-text vm-screen-error" role="alert">
          {`${vmScreenText.outputFailed}: ${outputError}`}
        </p>
      ) : null}
      {forgetError ? (
        <p className="error-text vm-screen-error" role="alert">
          {`${vmScreenText.forgetFailed}: ${forgetError}`}
        </p>
      ) : null}

      <div className="vm-screen-intervene">
        <div className="vm-screen-cancel-row">
          <button
            type="button"
            className="small vm-screen-cancel"
            data-testid="vm-exec-cancel"
            onClick={() => void cancel()}
            disabled={cancelling || (detached && exited)}
          >
            {cancelling ? vmScreenText.cancelling : vmScreenText.cancelExec}
          </button>
          {cancelResult ? (
            <span className="muted" role="status">{cancelResult}</span>
          ) : null}
          {cancelError ? (
            <p className="error-text vm-screen-error" role="alert">{cancelError}</p>
          ) : null}
        </div>

        {detached ? null : (
          <>
            <form className="vm-screen-stdin" onSubmit={submitLine}>
              <label className="vm-field vm-screen-stdin-field">
                <span className="vm-field-label">{vmScreenText.stdinLabel}</span>
                <input
                  className="vm-input"
                  data-testid="vm-stdin-input"
                  value={line}
                  onChange={(event) => setLine(event.target.value)}
                  placeholder={stdinOpen ? vmScreenText.stdinPlaceholder : vmScreenText.stdinClosed}
                  disabled={stdinDisabled}
                />
              </label>
              <button
                type="button"
                className="small"
                data-testid="vm-stdin-eof"
                onClick={() => void sendStdin("", true)}
                disabled={stdinDisabled}
              >
                {vmScreenText.sendEof}
              </button>
            </form>
            {stdinError ? (
              <p className="error-text vm-screen-error" role="alert">{stdinError}</p>
            ) : null}
          </>
        )}
      </div>
    </article>
  );
}

/** Bảng tiến trình trong guest, đã lọc và sắp theo CPU giảm dần. */
export function VmProcessTable({ processes, filter }: {
  processes: VmProcess[];
  filter: string;
}) {
  if (processes.length === 0) {
    return <p className="muted vm-screen-empty">{vmScreenText.processesEmpty}</p>;
  }
  const rows = selectProcesses(processes, filter);
  if (rows.length === 0) {
    return <p className="muted vm-screen-empty">{vmScreenText.processesNoMatch}</p>;
  }
  return (
    <div className="vm-screen-table-wrap">
      <table className="vm-screen-process-table" aria-label={vmScreenText.processSection}>
        <thead>
          <tr>
            <th scope="col">{vmScreenText.colPid}</th>
            <th scope="col">{vmScreenText.colUser}</th>
            <th scope="col">{vmScreenText.colCpu}</th>
            <th scope="col">{vmScreenText.colRam}</th>
            <th scope="col">{vmScreenText.colElapsed}</th>
            <th scope="col">{vmScreenText.colCommand}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((entry) => (
            <tr key={entry.pid}>
              <td className="vm-screen-num">{Number(entry.pid)}</td>
              <td>{entry.user ?? "—"}</td>
              <td className="vm-screen-num">
                {entry.cpu_percent_x100 === undefined
                  ? "—"
                  : `${(Number(entry.cpu_percent_x100) / 100).toFixed(1)}%`}
              </td>
              <td className="vm-screen-num">
                {formatBytes(entry.rss_bytes === undefined ? undefined : Number(entry.rss_bytes))}
              </td>
              <td className="vm-screen-num">
                {entry.elapsed_s === undefined
                  ? "—"
                  : formatDurationSeconds(Number(entry.elapsed_s))}
              </td>
              <td className="vm-screen-cmd-cell"><code>{entry.command}</code></td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Console khởi động của guest, thu gọn mặc định bằng `<details>`. */
export function VmConsoleSection({ open, onToggle, text, truncated, loading, error, onRefresh }: {
  open: boolean;
  onToggle: (open: boolean) => void;
  text: string;
  truncated: boolean;
  loading: boolean;
  error: string | undefined;
  onRefresh: () => void;
}) {
  return (
    <details
      className="vm-screen-console"
      open={open}
      onToggle={(event) => onToggle(event.currentTarget.open)}
    >
      <summary>{vmScreenText.consoleTitle}</summary>
      <div className="vm-screen-console-body">
        <div className="vm-screen-console-actions">
          <button
            type="button"
            className="small"
            data-testid="vm-console-refresh"
            onClick={onRefresh}
            disabled={loading}
          >
            {vmScreenText.consoleRefresh}
          </button>
        </div>
        {error ? <p className="error-text vm-screen-error" role="alert">{error}</p> : null}
        {loading ? <p className="muted" role="status">{vmScreenText.consoleLoading}</p> : null}
        {truncated ? <p className="muted vm-screen-note">{vmScreenText.consoleTruncated}</p> : null}
        <pre className="vm-screen-console-output" data-testid="vm-console-output" tabIndex={0}>
          {text || vmScreenText.consoleEmpty}
        </pre>
      </div>
    </details>
  );
}

export function VmScreen({ sessionId }: { sessionId: string }) {
  const { execs, error: execError } = useVmExecs(sessionId);
  const { processes, error: processError, busy: processBusy } = useVmProcesses(sessionId);
  const consoleState = useVmConsole(sessionId);
  const records = useSessionStore((state) => state.sessions);
  const [filter, setFilter] = useState("");

  return (
    <div className="vm-screen" data-testid="vm-screen" data-session-id={sessionId}>
      <section className="vm-screen-section" aria-label={vmScreenText.execSection}>
        <h4 className="info-section-title">{vmScreenText.execSection}</h4>
        <p className="muted vm-screen-note">{vmScreenText.cancelNote}</p>
        {execError ? (
          <p className="error-text vm-screen-error" role="alert">
            {`${vmScreenText.execFailed}: ${execError}`}
          </p>
        ) : null}
        {execs === undefined && !execError ? <p className="muted">…</p> : null}
        {execs?.length === 0 ? (
          <p className="muted vm-screen-empty">{vmScreenText.execEmpty}</p>
        ) : null}
        {execs && execs.length > 0 ? (
          <ul className="vm-screen-exec-list">
            {execs.map((exec) => (
              <li key={exec.exec_id}>
                <VmExecCard
                  sessionId={sessionId}
                  exec={exec}
                  output={toolOutputForCall(records[exec.session_id], exec.tool_call_id)}
                />
              </li>
            ))}
          </ul>
        ) : null}
      </section>

      <section className="vm-screen-section" aria-label={vmScreenText.processSection}>
        <h4 className="info-section-title">{vmScreenText.processSection}</h4>
        <label className="vm-field vm-screen-filter">
          <span className="vm-field-label">{vmScreenText.processFilterLabel}</span>
          <input
            className="vm-input"
            type="search"
            value={filter}
            placeholder={vmScreenText.processFilterPlaceholder}
            onChange={(event) => setFilter(event.target.value)}
          />
        </label>
        {processError ? (
          <p className="error-text vm-screen-error" role="alert">
            {`${vmScreenText.processesFailed}: ${processError}`}
          </p>
        ) : null}
        {processBusy ? (
          <p className="muted vm-screen-note" role="status" data-testid="vm-processes-busy">
            {processes === undefined ? vmScreenText.processesBusy : vmScreenText.processesBusyStale}
          </p>
        ) : null}
        {processes === undefined && !processError && !processBusy ? (
          <p className="muted">…</p>
        ) : null}
        {processes !== undefined ? (
          <VmProcessTable processes={processes} filter={filter} />
        ) : null}
      </section>

      <VmConsoleSection
        open={consoleState.open}
        onToggle={consoleState.setOpen}
        text={consoleState.result?.text ?? ""}
        truncated={consoleState.result?.truncated ?? false}
        loading={consoleState.loading}
        error={
          consoleState.error
            ? `${vmScreenText.consoleFailed}: ${consoleState.error}`
            : undefined
        }
        onRefresh={consoleState.refresh}
      />
    </div>
  );
}
