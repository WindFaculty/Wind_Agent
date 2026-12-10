import {
  AlertTriangle,
  Check,
  KeyRound,
  Loader2,
  LogIn,
  LogOut,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type { McpServerState, McpServerView } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useHostStore } from "../../state/hostStore";
import { activateOnEnter } from "../planning/RadioGroup";
import { ModalDialog } from "./ModalDialog";
import {
  blankMcpDraft,
  buildMcpUpsertParams,
  configFromView,
  draftFromMcpServer,
  effectiveMcpServers,
  importMcpConfig,
  listMcpServers,
  loginMcpServer,
  logoutMcpServer,
  mcpErrorMessage,
  removeMcpServer,
  restartMcpServer,
  upsertMcpServer,
  type McpFormDraft,
} from "./mcpActions";

function McpStateIcon({ state }: { state: McpServerState }) {
  if (state === "ready") return <Check size={12} aria-hidden="true" />;
  if (state === "starting") return <Loader2 size={12} className="tool-spin" aria-hidden="true" />;
  if (state === "needs_auth") return <KeyRound size={12} aria-hidden="true" />;
  if (state === "failed") return <AlertTriangle size={12} aria-hidden="true" />;
  return <X size={12} aria-hidden="true" />;
}

function mcpChipClass(state: McpServerState): string {
  if (state === "ready") return "ext-chip is-ok";
  if (state === "failed") return "ext-chip is-danger";
  if (state === "needs_auth" || state === "starting") return "ext-chip is-warn";
  return "ext-chip";
}

export function McpServerCard({
  server,
  busy,
  onToggle,
  onEdit,
  onRestart,
  onLogin,
  onLogout,
  onRemove,
}: {
  server: McpServerView;
  busy: boolean;
  onToggle: (enabled: boolean) => void;
  onEdit: () => void;
  onRestart: () => void;
  onLogin: () => void;
  onLogout: () => void;
  onRemove: () => void;
}) {
  const isHttp = server.transport.type === "http";
  const endpoint = isHttp
    ? server.transport.type === "http"
      ? server.transport.url
      : ""
    : server.transport.type === "stdio"
      ? [server.transport.command, ...(server.transport.args ?? [])].join(" ")
      : "";
  const showLogin = isHttp && server.state === "needs_auth";
  const showLogout = isHttp && server.state === "ready";

  return (
    <li className="ext-card" data-testid={`mcp-card-${server.id}`} data-state={server.state}>
      <div className="ext-card-main">
        <div className="ext-card-head">
          <label className="ext-toggle">
            <input
              type="checkbox"
              checked={server.enabled}
              disabled={busy}
              aria-label={vi.mcp.toggleLabel(server.id)}
              onChange={(event) => onToggle(event.currentTarget.checked)}
              onKeyDown={activateOnEnter}
            />
            <strong>{server.id}</strong>
          </label>
          <span className="ext-chip">{vi.mcp.transport[server.transport.type]}</span>
          <span className={mcpChipClass(server.state)} data-testid={`mcp-state-${server.id}`}>
            <McpStateIcon state={server.state} />
            <span>{vi.mcp.states[server.state]}</span>
          </span>
          {server.protocol_version ? (
            <span className="muted">{vi.mcp.protocolVersion(server.protocol_version)}</span>
          ) : null}
        </div>
        <code className="ext-path">{endpoint}</code>
        <p className="muted">
          {vi.mcp.toolStats(
            Number(server.tool_count),
            server.read_only_tools,
            server.ask_tools,
          )}
        </p>
        {server.error ? <p className="error-text">{server.error}</p> : null}
      </div>
      <div className="ext-card-actions">
        {showLogin ? (
          <button
            type="button"
            className="primary small"
            aria-label={vi.mcp.loginLabel(server.id)}
            disabled={busy}
            onClick={onLogin}
          >
            <LogIn size={12} aria-hidden="true" />
            <span>{vi.mcp.login}</span>
          </button>
        ) : null}
        {showLogout ? (
          <button
            type="button"
            className="ghost small"
            aria-label={vi.mcp.logoutLabel(server.id)}
            disabled={busy}
            onClick={onLogout}
          >
            <LogOut size={12} aria-hidden="true" />
            <span>{vi.mcp.logout}</span>
          </button>
        ) : null}
        <button
          type="button"
          className="ghost small"
          aria-label={vi.mcp.restartLabel(server.id)}
          disabled={busy || !server.enabled}
          onClick={onRestart}
        >
          <RefreshCw size={12} aria-hidden="true" />
          <span>{vi.mcp.restart}</span>
        </button>
        <button
          type="button"
          className="ghost small"
          aria-label={vi.mcp.editLabel(server.id)}
          disabled={busy}
          onClick={onEdit}
        >
          <Pencil size={12} aria-hidden="true" />
          <span>{vi.mcp.edit}</span>
        </button>
        <button
          type="button"
          className="ghost small danger"
          aria-label={vi.mcp.removeLabel(server.id)}
          disabled={busy}
          onClick={onRemove}
        >
          <Trash2 size={12} aria-hidden="true" />
          <span>{vi.mcp.remove}</span>
        </button>
      </div>
    </li>
  );
}

export function McpServerForm({
  draft,
  editing,
  busy,
  onChange,
  onSubmit,
  onCancel,
}: {
  draft: McpFormDraft;
  editing: boolean;
  busy: boolean;
  onChange: (next: McpFormDraft) => void;
  onSubmit: (event: FormEvent) => void;
  onCancel: () => void;
}) {
  return (
    <section className="panel" data-testid="mcp-upsert-form">
      <h2>{editing ? vi.mcp.formEditTitle(draft.id) : vi.mcp.formCreateTitle}</h2>
      <form className="settings-fields" onSubmit={onSubmit}>
        <label>
          <span>{vi.mcp.idLabel}</span>
          <input
            value={draft.id}
            placeholder={vi.mcp.idPlaceholder}
            readOnly={editing}
            onChange={(event) => onChange({ ...draft, id: event.target.value })}
          />
        </label>
        <label>
          <span>{vi.mcp.transportLabel}</span>
          <select
            value={draft.transportType}
            onChange={(event) =>
              onChange({
                ...draft,
                transportType: event.target.value as "stdio" | "http",
              })
            }
          >
            <option value="stdio">{vi.mcp.transport.stdio}</option>
            <option value="http">{vi.mcp.transport.http}</option>
          </select>
        </label>
        {draft.transportType === "stdio" ? (
          <>
            <label>
              <span>{vi.mcp.commandLabel}</span>
              <input
                value={draft.command}
                placeholder={vi.mcp.commandPlaceholder}
                onChange={(event) => onChange({ ...draft, command: event.target.value })}
              />
            </label>
            <label>
              <span>{vi.mcp.argsLabel}</span>
              <input
                value={draft.argsText}
                placeholder={vi.mcp.argsPlaceholder}
                onChange={(event) => onChange({ ...draft, argsText: event.target.value })}
              />
            </label>
          </>
        ) : (
          <label className="ext-full-span">
            <span>{vi.mcp.urlLabel}</span>
            <input
              value={draft.url}
              placeholder={vi.mcp.urlPlaceholder}
              onChange={(event) => onChange({ ...draft, url: event.target.value })}
            />
          </label>
        )}

        <label className="ext-checkbox-row ext-full-span">
          <input
            type="checkbox"
            checked={draft.enabled}
            onChange={(event) => onChange({ ...draft, enabled: event.currentTarget.checked })}
            onKeyDown={activateOnEnter}
          />
          <span>{vi.mcp.enabledLabel}</span>
        </label>

        <div className="ext-full-span ext-secrets-box">
          <strong>{vi.mcp.secretsTitle}</strong>
          <p className="muted">{vi.mcp.secretsHint}</p>
          {draft.existingRefs.length > 0 ? (
            <div className="muted">
              <span>{vi.mcp.savedSecretsLabel}: </span>
              <code>{draft.existingRefs.map((ref) => ref.name).join(", ")}</code>
            </div>
          ) : null}
          {draft.secretRows.map((row, index) => (
            <div key={index} className="ext-secret-row">
              <input
                value={row.name}
                aria-label={vi.mcp.secretKeyPlaceholder}
                placeholder={vi.mcp.secretKeyPlaceholder}
                onChange={(event) => {
                  const next = [...draft.secretRows];
                  next[index] = { ...row, name: event.target.value };
                  onChange({ ...draft, secretRows: next });
                }}
              />
              <input
                type="password"
                autoComplete="off"
                value={row.value}
                aria-label={vi.mcp.secretValuePlaceholder}
                placeholder={vi.mcp.secretValuePlaceholder}
                onChange={(event) => {
                  const next = [...draft.secretRows];
                  next[index] = { ...row, value: event.target.value };
                  onChange({ ...draft, secretRows: next });
                }}
              />
              <button
                type="button"
                className="ghost small"
                onClick={() =>
                  onChange({
                    ...draft,
                    secretRows: draft.secretRows.filter((_, i) => i !== index),
                  })
                }
              >
                {vi.mcp.removeSecretRow}
              </button>
            </div>
          ))}
          <button
            type="button"
            className="ghost small"
            onClick={() =>
              onChange({
                ...draft,
                secretRows: [...draft.secretRows, { name: "", value: "" }],
              })
            }
          >
            {vi.mcp.addSecretRow}
          </button>
        </div>

        <div className="ext-dialog-actions ext-full-span">
          <button type="button" className="ghost" onClick={onCancel} disabled={busy}>
            {vi.models.cancel}
          </button>
          <button type="submit" className="primary" disabled={busy}>
            {busy ? vi.mcp.savingServer : vi.mcp.saveServer}
          </button>
        </div>
      </form>
    </section>
  );
}

export function McpRemoveDialog({
  serverId,
  onClose,
  onRemoved,
}: {
  serverId: string;
  onClose: () => void;
  onRemoved: () => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await removeMcpServer(activeHost(), serverId);
      onRemoved();
      onClose();
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.actionFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      title={vi.mcp.removeTitle}
      busy={busy}
      onClose={onClose}
      initialFocusRef={confirmRef}
      testId="mcp-remove-dialog"
    >
      <p>{vi.mcp.removeBody(serverId)}</p>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <div className="ext-dialog-actions">
        <button type="button" className="ghost" onClick={onClose} disabled={busy}>
          {vi.models.cancel}
        </button>
        <button
          type="button"
          className="danger"
          ref={confirmRef}
          onClick={() => void confirm()}
          disabled={busy}
        >
          {vi.mcp.confirmRemove}
        </button>
      </div>
    </ModalDialog>
  );
}

export function McpPanel() {
  const storedServers = useHostStore((state) => state.mcpServers);
  const statuses = useHostStore((state) => state.mcpStatuses);
  const setMcpServers = useHostStore((state) => state.setMcpServers);
  const setMcpRestarting = useHostStore((state) => state.setMcpRestarting);
  const servers = effectiveMcpServers(storedServers, statuses);

  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [formOpen, setFormOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<McpFormDraft>(blankMcpDraft);
  const [saveBusy, setSaveBusy] = useState(false);

  const [importJson, setImportJson] = useState("");
  const [importBusy, setImportBusy] = useState(false);
  const [removingId, setRemovingId] = useState<string | null>(null);

  const reload = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const list = await listMcpServers(activeHost());
      setMcpServers(list);
    } catch {
      setError(vi.mcp.loadFailed);
    } finally {
      setLoading(false);
    }
  }, [setMcpServers]);

  useEffect(() => {
    void reload();
  }, [reload]);

  async function toggleEnabled(server: McpServerView, enabled: boolean) {
    setBusyId(server.id);
    setError(null);
    setNotice(null);
    try {
      await upsertMcpServer(activeHost(), { server: configFromView(server, enabled) });
      await reload();
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.saveFailed));
    } finally {
      setBusyId(null);
    }
  }

  async function restart(serverId: string) {
    setBusyId(serverId);
    setError(null);
    setNotice(null);
    try {
      const nextState = await restartMcpServer(activeHost(), serverId);
      setMcpRestarting(serverId, nextState);
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.actionFailed));
    } finally {
      setBusyId(null);
    }
  }

  async function login(serverId: string) {
    setBusyId(serverId);
    setError(null);
    setNotice(null);
    try {
      await loginMcpServer(activeHost(), serverId);
      setNotice(vi.mcp.loginStarted(serverId));
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.actionFailed));
    } finally {
      setBusyId(null);
    }
  }

  async function logout(serverId: string) {
    setBusyId(serverId);
    setError(null);
    setNotice(null);
    try {
      await logoutMcpServer(activeHost(), serverId);
      await reload();
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.actionFailed));
    } finally {
      setBusyId(null);
    }
  }

  async function submitForm(event: FormEvent) {
    event.preventDefault();
    if (saveBusy) return;
    setSaveBusy(true);
    setError(null);
    setNotice(null);
    try {
      await upsertMcpServer(activeHost(), buildMcpUpsertParams(draft));
      // Clear secret fields immediately so they are never kept or rendered.
      setDraft(blankMcpDraft());
      setFormOpen(false);
      setEditing(false);
      await reload();
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.saveFailed));
    } finally {
      setSaveBusy(false);
    }
  }

  async function submitImport(event: FormEvent) {
    event.preventDefault();
    if (importBusy || importJson.trim().length === 0) return;
    setImportBusy(true);
    setError(null);
    setNotice(null);
    try {
      const ids = await importMcpConfig(activeHost(), importJson);
      setImportJson("");
      setNotice(vi.mcp.importedDone(ids));
      await reload();
    } catch (caught) {
      setError(mcpErrorMessage(caught, vi.mcp.importFailed));
    } finally {
      setImportBusy(false);
    }
  }

  return (
    <div className="ext-stack" data-testid="mcp-panel">
      <section className="panel" aria-label={vi.mcp.ariaLabel}>
        <div className="panel-heading">
          <div>
            <h2>{vi.mcp.title}</h2>
            <p className="muted">{vi.mcp.lead}</p>
          </div>
          <button
            type="button"
            className="ghost small"
            onClick={() => {
              setEditing(false);
              setDraft(blankMcpDraft());
              setFormOpen(true);
            }}
          >
            <Plus size={14} aria-hidden="true" />
            <span>{vi.mcp.addButton}</span>
          </button>
        </div>

        {error ? <p className="error-text" role="alert">{error}</p> : null}
        {notice ? <p className="muted" role="status">{notice}</p> : null}
        {loading && servers.length === 0 ? <p className="muted">{vi.common.loading}</p> : null}
        {!loading && servers.length === 0 ? <p className="muted">{vi.mcp.empty}</p> : null}

        {servers.length > 0 ? (
          <ul className="ext-card-list">
            {servers.map((server) => (
              <McpServerCard
                key={server.id}
                server={server}
                busy={busyId === server.id}
                onToggle={(enabled) => void toggleEnabled(server, enabled)}
                onEdit={() => {
                  setEditing(true);
                  setDraft(draftFromMcpServer(server));
                  setFormOpen(true);
                }}
                onRestart={() => void restart(server.id)}
                onLogin={() => void login(server.id)}
                onLogout={() => void logout(server.id)}
                onRemove={() => setRemovingId(server.id)}
              />
            ))}
          </ul>
        ) : null}

        <p className="muted hint">{vi.mcp.policyFootnote}</p>
      </section>

      {formOpen ? (
        <McpServerForm
          draft={draft}
          editing={editing}
          busy={saveBusy}
          onChange={setDraft}
          onSubmit={(event) => void submitForm(event)}
          onCancel={() => {
            setDraft(blankMcpDraft());
            setFormOpen(false);
          }}
        />
      ) : null}

      <section className="panel">
        <h2>{vi.mcp.importTitle}</h2>
        <form className="ext-stack" onSubmit={(event) => void submitImport(event)}>
          <textarea
            rows={4}
            value={importJson}
            aria-label={vi.mcp.importTitle}
            placeholder={vi.mcp.importPlaceholder}
            onChange={(event) => setImportJson(event.target.value)}
          />
          <div className="ext-dialog-actions">
            <button
              type="submit"
              className="primary"
              disabled={importBusy || importJson.trim().length === 0}
            >
              {importBusy ? vi.mcp.importing : vi.mcp.importButton}
            </button>
          </div>
        </form>
      </section>

      {removingId ? (
        <McpRemoveDialog
          serverId={removingId}
          onClose={() => setRemovingId(null)}
          onRemoved={() => void reload()}
        />
      ) : null}
    </div>
  );
}
