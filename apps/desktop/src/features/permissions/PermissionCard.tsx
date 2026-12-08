import { useState } from "react";
import type { PermissionCategory, PermissionDecision } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import type { PermissionRequested } from "../../state/sessionStore";
import {
  answerPermission,
  permissionErrorKind,
  type PermissionErrorKind,
} from "./permissionActions";

const CATEGORY_LABELS: Record<PermissionCategory, string> = vi.permissions.categories;

export function PermissionCard({ request }: { request: PermissionRequested }) {
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const [error, setError] = useState<PermissionErrorKind | null>(null);

  async function answer(decision: PermissionDecision) {
    if (busy || sent) return;
    setBusy(true);
    setError(null);
    try {
      await answerPermission(activeHost(), request, decision);
      setSent(true);
    } catch (caught) {
      setError(permissionErrorKind(caught));
    } finally {
      setBusy(false);
    }
  }

  const errorText =
    error === "invalid"
      ? vi.permissions.invalidToken
      : error === "expired"
        ? vi.permissions.expiredToken
        : error === "other"
          ? vi.permissions.responseFailed
          : null;

  return (
    <section
      id={`permission-${request.request_id}`}
      className="permission-card"
      role="alert"
      aria-label={vi.permissions.title}
      data-testid="permission-card"
      data-category={request.category}
      data-request-id={request.request_id}
      tabIndex={-1}
    >
      <header className="permission-header">
        <span className="permission-category">{CATEGORY_LABELS[request.category]}</span>
        <strong>{vi.permissions.title}</strong>
      </header>
      <p className="permission-reason">
        <span className="permission-label">{vi.permissions.reason}</span>
        {request.summary}
      </p>
      {request.command ? (
        <div className="permission-detail">
          <span className="permission-label">{vi.permissions.command}</span>
          <code>{request.command}</code>
        </div>
      ) : null}
      {request.paths.length > 0 ? (
        <div className="permission-detail">
          <span className="permission-label">{vi.permissions.paths}</span>
          <ul className="permission-paths">
            {request.paths.map((path) => (
              <li key={path}>
                <code>{path}</code>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {errorText ? <p className="error-text">{errorText}</p> : null}
      {sent ? <p className="muted">{vi.permissions.waiting}</p> : null}
      <div className="permission-actions">
        <button
          type="button"
          className="primary"
          data-testid="permission-allow"
          onClick={() => void answer("allow_once")}
          disabled={busy || sent}
        >
          {busy ? vi.permissions.sending : vi.permissions.allowOnce}
        </button>
        <button
          type="button"
          className="danger"
          data-testid="permission-deny"
          onClick={() => void answer("deny")}
          disabled={busy || sent}
        >
          {vi.permissions.deny}
        </button>
      </div>
    </section>
  );
}
