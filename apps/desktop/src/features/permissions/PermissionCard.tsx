import {
  AppWindow,
  Bot,
  Download,
  FolderInput,
  GitBranch,
  KeyRound,
  Lock,
  Network,
  PackagePlus,
  Send,
  Terminal,
  Trash2,
  Wallet,
} from "lucide-react";
import { useState } from "react";
import type { PermissionCategory, PermissionDecision } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import type { PermissionRequested } from "../../state/sessionStore";
import { activateOnEnter } from "../planning/RadioGroup";
import {
  answerPermission,
  browserAskDetails,
  canRememberPermission,
  permissionErrorKind,
  type PermissionErrorKind,
} from "./permissionActions";

const CATEGORY_LABELS: Record<PermissionCategory, string> = vi.permissions.categories;

const CATEGORY_ICONS: Record<PermissionCategory, typeof Trash2> = {
  bash_job_only: Terminal,
  delete: Trash2,
  install_or_download: PackagePlus,
  outside_workspace: FolderInput,
  git_remote_or_reset: GitBranch,
  secret_file: Lock,
  external_agent: Bot,
  private_network: Network,
  browser_submit: Send,
  browser_credential: KeyRound,
  browser_download: Download,
  budget: Wallet,
  desktop_control: AppWindow,
};

export function PermissionCard({ request }: { request: PermissionRequested }) {
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const [remember, setRemember] = useState(false);
  const [error, setError] = useState<PermissionErrorKind | null>(null);
  const allowRemember = canRememberPermission(request);

  async function answer(decision: PermissionDecision) {
    if (busy || sent) return;
    setBusy(true);
    setError(null);
    try {
      await answerPermission(activeHost(), request, decision, decision === "allow_once" && remember);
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
  const Icon = CATEGORY_ICONS[request.category];
  const browserAsk = browserAskDetails(request);
  const remainingPaths = browserAsk ? browserAsk.extraPaths : request.paths;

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
        <span className="permission-icon" aria-hidden="true">
          <Icon size={14} />
        </span>
        <span className="permission-category">{CATEGORY_LABELS[request.category]}</span>
        <strong>{vi.permissions.title}</strong>
      </header>
      <p className="permission-reason" data-testid="permission-reason">
        <span className="permission-label">{vi.permissions.reason}</span>
        {browserAsk ? browserAsk.reason : request.summary}
      </p>
      {browserAsk ? (
        <div className="permission-browser-details" data-testid="permission-browser-details">
          {browserAsk.origin ? (
            <div className="permission-detail">
              <span className="permission-label">{vi.permissions.origin}</span>
              <code data-testid="permission-origin">{browserAsk.origin}</code>
            </div>
          ) : null}
          <div className="permission-detail">
            <span className="permission-label">{vi.permissions.action}</span>
            <code data-testid="permission-action">{browserAsk.action}</code>
          </div>
        </div>
      ) : null}
      {request.command ? (
        <div className="permission-detail">
          <span className="permission-label">{vi.permissions.command}</span>
          <code>{request.command}</code>
        </div>
      ) : null}
      {remainingPaths.length > 0 ? (
        <div className="permission-detail">
          <span className="permission-label">{vi.permissions.paths}</span>
          <ul className="permission-paths">
            {remainingPaths.map((path) => (
              <li key={path}>
                <code>{path}</code>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {allowRemember ? (
        <label className="permission-remember">
          <input
            type="checkbox"
            data-testid="permission-remember"
            checked={remember}
            disabled={busy || sent}
            onChange={(event) => setRemember(event.currentTarget.checked)}
            onKeyDown={activateOnEnter}
          />
          <span>{vi.permissions.rememberMcp}</span>
        </label>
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
          className="ghost"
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
