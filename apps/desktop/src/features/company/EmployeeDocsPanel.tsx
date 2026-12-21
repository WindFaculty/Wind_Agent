import { RefreshCw, Save } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import type {
  EmployeeDocKind,
  EmployeeProfile,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { activeHost } from "../../state/runtime";

const KINDS: EmployeeDocKind[] = ["soul", "memory"];
const encoder = new TextEncoder();

function byteLength(text: string): number {
  return encoder.encode(text).length;
}

function docErrorMessage(error: unknown, fallback: string): string {
  if (
    error instanceof RpcCallError &&
    typeof error.data === "object" &&
    error.data !== null &&
    "code" in error.data &&
    error.data.code === "lifecycle_conflict"
  ) {
    return vi.company.docs.conflict;
  }
  if (error instanceof RpcCallError && error.message.trim().length > 0) {
    return error.message;
  }
  return fallback;
}

export function EmployeeDocsPanel({
  host,
}: {
  host?: Pick<HostClient, "call">;
} = {}) {
  const strings = vi.company.docs;
  const getHost = () => host ?? activeHost();
  const [employees, setEmployees] = useState<EmployeeProfile[]>([]);
  const [employeesLoaded, setEmployeesLoaded] = useState(false);
  const [selectedId, setSelectedId] = useState<string>("");
  const [kind, setKind] = useState<EmployeeDocKind>("soul");
  const [content, setContent] = useState("");
  const [savedContent, setSavedContent] = useState("");
  const [updatedMs, setUpdatedMs] = useState<number>(0);
  const [maxBytes, setMaxBytes] = useState<number>(kind === "soul" ? 2048 : 4096);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const loadEmployees = useCallback(async () => {
    setError(null);
    try {
      const result = await getHost().call("company/org/get", {});
      setEmployees(result.employees);
      setEmployeesLoaded(true);
      setSelectedId((current) => {
        if (current && result.employees.some((employee) => employee.id === current)) {
          return current;
        }
        return result.employees[0]?.id ?? "";
      });
    } catch {
      setEmployeesLoaded(true);
      setError(strings.loadEmployeesFailed);
    }
  }, [host, strings.loadEmployeesFailed]);

  useEffect(() => {
    void loadEmployees();
  }, [loadEmployees]);

  const loadDoc = useCallback(async () => {
    if (!selectedId) {
      setContent("");
      setSavedContent("");
      return;
    }
    setLoading(true);
    setError(null);
    setNotice(null);
    try {
      const result = await getHost().call("company/employee/doc/get", {
        employee_id: selectedId,
        kind,
      });
      setContent(result.content);
      setSavedContent(result.content);
      setUpdatedMs(result.updated_ms);
      setMaxBytes(result.max_bytes);
    } catch (caught) {
      setError(docErrorMessage(caught, strings.loadFailed));
    } finally {
      setLoading(false);
    }
  }, [host, kind, selectedId, strings.loadFailed]);

  useEffect(() => {
    void loadDoc();
  }, [loadDoc]);

  const usedBytes = useMemo(() => byteLength(content), [content]);
  const dirty = content !== savedContent;
  const tooLarge = usedBytes > maxBytes;

  async function save() {
    if (!selectedId || busy || !dirty || tooLarge) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const result = await getHost().call("company/employee/doc/update", {
        employee_id: selectedId,
        kind,
        content,
        expected_updated_ms: updatedMs,
      });
      setContent(result.content);
      setSavedContent(result.content);
      setUpdatedMs(result.updated_ms);
      setMaxBytes(result.max_bytes);
      setNotice(strings.saved);
    } catch (caught) {
      setError(docErrorMessage(caught, strings.saveFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section
      className="panel company-docs"
      aria-label={strings.ariaLabel}
      data-testid="employee-docs-panel"
    >
      <div className="panel-heading">
        <div>
          <h2>{strings.title}</h2>
          <p className="muted">{strings.lead}</p>
        </div>
        <button
          type="button"
          className="ghost small"
          onClick={() => void loadDoc()}
          disabled={loading || !selectedId}
        >
          <RefreshCw size={13} aria-hidden="true" />
          <span>{strings.reload}</span>
        </button>
      </div>

      {employeesLoaded && employees.length === 0 ? (
        <p className="muted" data-testid="employee-docs-empty">
          {strings.noEmployees}
        </p>
      ) : null}

      {employees.length > 0 ? (
        <>
          <label className="company-docs-employee">
            <span>{strings.employeeLabel}</span>
            <select
              value={selectedId}
              data-testid="employee-docs-select"
              onChange={(event) => setSelectedId(event.target.value)}
            >
              {employees.map((employee) => (
                <option key={employee.id} value={employee.id}>
                  {employee.name} · {employee.title} ({employee.id})
                </option>
              ))}
            </select>
          </label>
          <div className="segmented" role="tablist" aria-label={strings.ariaLabel}>
            {KINDS.map((candidate) => (
              <button
                key={candidate}
                type="button"
                role="tab"
                aria-selected={kind === candidate}
                data-testid={`employee-docs-kind-${candidate}`}
                className={`ghost small${kind === candidate ? " is-active" : ""}`}
                onClick={() => setKind(candidate)}
              >
                {candidate === "soul" ? strings.kindSoul : strings.kindMemory}
              </button>
            ))}
          </div>
          <p className="muted" data-testid="employee-docs-hint">
            {kind === "soul" ? strings.soulHint : strings.memoryHint}
          </p>
          <textarea
            rows={8}
            value={content}
            aria-label={kind === "soul" ? strings.kindSoul : strings.kindMemory}
            data-testid="employee-docs-textarea"
            disabled={loading || busy}
            onChange={(event) => setContent(event.target.value)}
          />
          <div className="company-docs-actions">
            <span
              className={`muted${tooLarge ? " error-text" : ""}`}
              data-testid="employee-docs-counter"
            >
              {strings.counter(usedBytes, maxBytes)}
              {tooLarge ? ` · ${strings.maxExceeded}` : ""}
            </span>
            <button
              type="button"
              className="primary small"
              data-testid="employee-docs-save"
              disabled={busy || loading || !dirty || tooLarge}
              onClick={() => void save()}
            >
              <Save size={12} aria-hidden="true" />
              <span>{busy ? strings.saving : strings.save}</span>
            </button>
          </div>
        </>
      ) : null}

      {error ? (
        <p className="error-text" role="alert" data-testid="employee-docs-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="muted" role="status" data-testid="employee-docs-notice">
          {notice}
        </p>
      ) : null}
    </section>
  );
}
