import {
  Check, ChevronDown, Globe, HardDrive, KeyRound, LogIn, MoreHorizontal, Pencil, Plus, RefreshCw, Server,
} from "lucide-react";
import { useRef, useState, type MouseEvent } from "react";
import type {
  AuthKind,
  CredentialStatus,
  HealthState,
  ModelCatalogEntry,
  Protocol,
  ProviderInfo,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { Select } from "../../ui/Select";
import { healthDotClass } from "./picker";
import { ProviderLogo } from "./ProviderLogo";
import {
  ALL_PROTOCOLS,
  CODEX_ID,
  SEARCH_PROVIDER_IDS,
  codexLimitText,
  credentialErrorLabel,
  formatProviderHost,
  isSearchProvider,
  normalizeProtocols,
  providerRows,
  providerTestText,
  validateProviderForm,
  type ProviderFormErrors,
  type ProviderFormValues,
  type ProviderRow,
} from "./providers";

const WAIT_TIMEOUT_MS = 300_000;

const PROTOCOL_OPTIONS: { value: Protocol; label: string }[] = ALL_PROTOCOLS.map((value) => ({
  value,
  label: vi.models.protocols[value],
}));

const AUTH_OPTIONS: { value: AuthKind; label: string }[] = [
  { value: "bearer", label: vi.models.authKinds.bearer },
  { value: "x-api-key", label: vi.models.authKinds["x-api-key"] },
  { value: "x-goog-api-key", label: vi.models.authKinds["x-goog-api-key"] },
  { value: "none", label: vi.models.authKinds.none },
];

const EMPTY_FORM: ProviderFormValues = {
  id: "",
  name: "",
  protocol: "openai_chat",
  protocols: ["openai_chat"],
  base_url: "",
  auth: "bearer",
};

function formErrorText(error: string | undefined): string | null {
  switch (error) {
    case "formInvalidId":
      return vi.models.formInvalidId;
    case "formInvalidName":
      return vi.models.formInvalidName;
    case "formInvalidUrl":
      return vi.models.formInvalidUrl;
    case "formInvalidProtocol":
      return vi.models.formInvalidProtocol;
    default:
      return null;
  }
}

function closeMenu(event: MouseEvent<HTMLButtonElement>): void {
  event.currentTarget.closest("details")?.removeAttribute("open");
}

export function ProvidersPanel({
  providers,
  credentials,
  models,
  loading = false,
  onReload,
  selectedProviderId = null,
  onSelectProvider,
  probeHealth,
  onProbeHealth,
}: {
  providers: ProviderInfo[];
  credentials: CredentialStatus[];
  models: ModelCatalogEntry[];
  loading?: boolean;
  onReload: () => unknown;
  selectedProviderId?: string | null;
  onSelectProvider?: (id: string | null) => void;
  probeHealth?: Readonly<Record<string, HealthState>>;
  onProbeHealth?: (id: string, health: HealthState | null) => void;
}) {
  const formDetailsRef = useRef<HTMLDetailsElement>(null);
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [message, setMessage] = useState<
    Record<string, { text: string; tone: "ok" | "error" } | undefined>
  >({});
  const [localProbeHealth, setLocalProbeHealth] = useState<Record<string, HealthState>>({});
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState<string | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [form, setForm] = useState<ProviderFormValues>(EMPTY_FORM);
  const [formErrors, setFormErrors] = useState<ProviderFormErrors>({});
  const [formBusy, setFormBusy] = useState(false);
  const [formMessage, setFormMessage] = useState<string | null>(null);

  const activeProbeHealth = probeHealth ?? localProbeHealth;

  function recordProbeHealth(id: string, health: HealthState | null): void {
    if (onProbeHealth) {
      onProbeHealth(id, health);
      return;
    }
    setLocalProbeHealth((current) => {
      if (health === null) {
        const { [id]: _removed, ...rest } = current;
        return rest;
      }
      return { ...current, [id]: health };
    });
  }

  const mainRows = providerRows(
    providers.filter((provider) => !isSearchProvider(provider.id)),
    credentials,
    models,
    activeProbeHealth,
  );
  const keyStatus = new Map(credentials.map((entry) => [entry.provider_id, entry.has_key]));
  const searchRows: ProviderRow[] = SEARCH_PROVIDER_IDS.map((id) => ({
    id,
    name: vi.models.searchProviders[id],
    protocol: "openai_chat",
    protocols: ["openai_chat"],
    baseUrl: "",
    auth: "bearer",
    builtin: true,
    hasKey: keyStatus.get(id) ?? false,
    noAuth: false,
    modelCount: 0,
    health: activeProbeHealth[id] ?? "unknown",
  }));

  function setRowMessage(id: string, text: string, tone: "ok" | "error"): void {
    setMessage((current) => ({ ...current, [id]: { text, tone } }));
  }

  function clearRowMessage(id: string): void {
    setMessage((current) => {
      if (!(id in current)) return current;
      const { [id]: _removed, ...rest } = current;
      return rest;
    });
  }

  async function promptKey(event: MouseEvent<HTMLButtonElement>, id: string) {
    closeMenu(event);
    const codex = id === CODEX_ID;
    setPendingKey(id);
    setRowMessage(id, codex ? vi.models.codex.waiting : vi.models.waitingDialog, "ok");
    const timeout = setTimeout(() => {
      setRowMessage(id, vi.models.waitingTimeout, "error");
    }, WAIT_TIMEOUT_MS);
    try {
      const result = await activeHost().call("credentials/prompt", { provider_id: id });
      if (result.stored) {
        recordProbeHealth(id, null);
        await onReload();
        if (codex && result.error_code) {
          setRowMessage(id, credentialErrorLabel(result.error_code) ?? vi.models.codex.failed, "error");
        } else {
          setRowMessage(id, codex ? vi.models.codex.connected : vi.models.keyStored, "ok");
        }
      } else {
        setRowMessage(
          id,
          credentialErrorLabel(result.error_code) ?? (codex ? vi.models.codex.failed : vi.models.keyNotStored),
          "error",
        );
      }
    } catch {
      setRowMessage(id, codex ? vi.models.codex.failed : vi.models.promptFailed, "error");
    } finally {
      clearTimeout(timeout);
      setPendingKey(null);
    }
  }

  async function testKey(event: MouseEvent<HTMLButtonElement>, row: ProviderRow) {
    closeMenu(event);
    setRowMessage(row.id, vi.common.loading, "ok");
    try {
      const result = await activeHost().call("providers/test", { provider_id: row.id });
      setRowMessage(row.id, row.id === CODEX_ID ? codexLimitText(result) : providerTestText(result), result.ok ? "ok" : "error");
      recordProbeHealth(row.id, result.ok ? "healthy" : "open");
    } catch {
      setRowMessage(row.id, vi.models.testFailed, "error");
      recordProbeHealth(row.id, "open");
    }
  }

  async function deleteKey(id: string) {
    setConfirmDelete(null);
    try {
      await activeHost().call("credentials/delete", { provider_id: id });
      recordProbeHealth(id, null);
      await onReload();
      setRowMessage(id, id === CODEX_ID ? vi.models.codex.disconnected : vi.models.keyDeleted, "ok");
    } catch {
      setRowMessage(id, id === CODEX_ID ? vi.models.codex.logoutFailed : vi.models.deleteFailed, "error");
    }
  }

  async function refreshCatalog(id: string) {
    setRefreshing(id);
    try {
      const result = await activeHost().call("models/refresh", { provider_id: id });
      await onReload();
      setRowMessage(id, vi.models.refreshed(Number(result.models)), "ok");
    } catch {
      setRowMessage(id, vi.models.refreshFailed, "error");
    } finally {
      setRefreshing(null);
    }
  }

  function startEditProvider(event: MouseEvent<HTMLButtonElement>, row: ProviderRow) {
    closeMenu(event);
    setEditingId(row.id);
    setForm({
      id: row.id,
      name: row.name,
      protocol: row.protocol,
      protocols: normalizeProtocols(row.protocol, row.protocols),
      base_url: row.baseUrl,
      auth: row.auth,
    });
    setFormErrors({});
    setFormMessage(null);
    setFormOpen(true);
    requestAnimationFrame(() => {
      formDetailsRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    });
  }

  function cancelEditProvider() {
    setEditingId(null);
    setForm(EMPTY_FORM);
    setFormErrors({});
    setFormMessage(null);
    setFormOpen(false);
  }

  function setPrimaryProtocol(protocol: Protocol) {
    setForm((current) => ({
      ...current,
      protocol,
      protocols: normalizeProtocols(protocol, current.protocols),
    }));
    setFormErrors((current) => ({ ...current, protocol: undefined }));
  }

  function toggleSupportedProtocol(protocol: Protocol) {
    if (protocol === form.protocol) return;
    setForm((current) => {
      const normalized = normalizeProtocols(current.protocol, current.protocols);
      const next = normalized.includes(protocol)
        ? normalized.filter((item) => item !== protocol)
        : [...normalized, protocol];
      return { ...current, protocols: next };
    });
    setFormErrors((current) => ({ ...current, protocol: undefined }));
  }

  function toggleAllProtocols() {
    setForm((current) => {
      const normalized = normalizeProtocols(current.protocol, current.protocols);
      const allSelected = ALL_PROTOCOLS.every((p) => normalized.includes(p));
      return {
        ...current,
        protocols: allSelected
          ? [current.protocol]
          : normalizeProtocols(current.protocol, ALL_PROTOCOLS),
      };
    });
    setFormErrors((current) => ({ ...current, protocol: undefined }));
  }

  async function saveProvider() {
    const protocols = normalizeProtocols(form.protocol, form.protocols);
    const errors = validateProviderForm({ ...form, protocols });
    setFormErrors(errors);
    if (Object.keys(errors).length > 0) return;
    const isEditing = editingId !== null;
    setFormBusy(true);
    setFormMessage(null);
    try {
      await activeHost().call("providers/upsert", {
        id: form.id,
        name: form.name.trim(),
        protocol: form.protocol,
        protocols,
        base_url: form.base_url.trim(),
        auth: form.auth,
      });
      recordProbeHealth(form.id, null);
      await onReload();
      setEditingId(null);
      setForm(EMPTY_FORM);
      setFormErrors({});
      setFormMessage(isEditing ? vi.models.providerUpdated : vi.models.providerSaved);
    } catch {
      setFormMessage(vi.models.formSubmitFailed);
    } finally {
      setFormBusy(false);
    }
  }

  async function removeProvider(id: string) {
    setConfirmRemove(null);
    try {
      await activeHost().call("providers/remove", { id });
      if (selectedProviderId === id) {
        onSelectProvider?.(null);
      }
      if (editingId === id) {
        cancelEditProvider();
      }
      clearRowMessage(id);
      recordProbeHealth(id, null);
      await onReload();
    } catch {
      setRowMessage(id, vi.models.providerRemoveFailed, "error");
    }
  }

  function updateForm<K extends keyof ProviderFormValues>(
    key: K,
    value: ProviderFormValues[K],
  ) {
    setForm((current) => ({ ...current, [key]: value }));
    setFormErrors((current) => ({ ...current, [key]: undefined }));
  }

  function providerItem(row: ProviderRow, search: boolean) {
    const codex = row.id === CODEX_ID;
    const api = row.id === "openai";
    const entry = message[row.id];
    const KeyIcon = row.noAuth ? HardDrive : row.hasKey ? Check : KeyRound;
    const selectable = !search && onSelectProvider !== undefined;
    const selected = selectable && selectedProviderId === row.id;
    const customHost = !search && !row.builtin ? formatProviderHost(row.baseUrl) : null;
    const extraProtocols = row.protocols.length - 1;
    const protocolSummary = extraProtocols > 0
      ? `${vi.models.protocolsShort[row.protocol]} ${vi.models.extraProtocolsCount(extraProtocols)}`
      : vi.models.protocolsShort[row.protocol];
    const allProtocolsTitle = row.protocols.map((p) => vi.models.protocols[p]).join(" → ");
    const rowMeta = !search
      ? [
          !row.builtin && row.name !== row.id ? row.id : null,
          !row.builtin || extraProtocols > 0 ? protocolSummary : null,
          customHost,
        ].filter((part): part is string => Boolean(part))
      : [];
    const rowTitle = [row.id, !search ? allProtocolsTitle : null, row.baseUrl]
      .filter(Boolean)
      .join(" · ");
    return (
      <li
        key={row.id}
        className={`provider-row${selectable ? " is-selectable" : ""}${selected ? " is-selected" : ""}`}
        data-testid="provider-card"
        data-provider-id={row.id}
        data-search={search ? "true" : undefined}
        onClick={(event) => {
          if (!selectable) return;
          const target = event.target as HTMLElement | null;
          if (target?.closest("details, button, a, input, select")) return;
          onSelectProvider(selected ? null : row.id);
        }}
      >
        <span className="provider-identity">
          <ProviderLogo id={row.id} />
          <span
            className={`health-dot ${healthDotClass(row.health)}`}
            data-testid="provider-health"
            data-health={row.health}
            title={vi.chat.health[row.health]}
            aria-label={vi.chat.health[row.health]}
            role="img"
          />
        </span>
        <span className="provider-row-main" title={rowTitle}>
          <strong>{row.name}{api && " · API key"}</strong>
          {!search && (
            <span className="provider-count">
              {codex ? <>{vi.models.codex.quota} · </> : null}
              {rowMeta.length > 0 ? <>{rowMeta.join(" · ")} · </> : null}
              <span data-testid="provider-model-count">{vi.models.modelCount(row.modelCount)}</span>
            </span>
          )}
        </span>
        {codex && !row.hasKey ? (
          <button
            type="button"
            className="key-state codex-sign-in small"
            data-testid="codex-login"
            disabled={pendingKey !== null}
            onClick={(event) => void promptKey(event, CODEX_ID)}
          >
            <LogIn size={14} aria-hidden="true" />{vi.models.codex.signIn}
          </button>
        ) : <span
          className="key-state"
          data-testid="key-state"
          data-has-key={row.hasKey}
          data-auth={row.noAuth ? "none" : row.hasKey ? "stored" : "missing"}
        >
          <KeyIcon size={13} aria-hidden="true" />
          {codex ? vi.models.codex.signedIn : row.noAuth
            ? vi.models.authKinds.none
            : row.hasKey
              ? vi.models.keyPresent
              : vi.models.keyMissing}
        </span>}
        <details
          className="provider-menu"
          data-testid="provider-menu"
          onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false;
          }}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.currentTarget.open = false;
              event.currentTarget.querySelector("summary")?.focus();
            }
          }}
        >
          <summary aria-label={`${vi.models.actions} · ${row.name}`} title={vi.models.actions}>
            <MoreHorizontal size={17} aria-hidden="true" />
          </summary>
          <div className="provider-menu-list">
            {api && providers.some(p => p.id === CODEX_ID) && !keyStatus.get(CODEX_ID) ? (
              <button
                type="button"
                className="ghost small"
                disabled={pendingKey !== null}
                onClick={(event) => void promptKey(event, CODEX_ID)}
              >
                {vi.models.codex.signInFromApi}
              </button>
            ) : null}
            {!row.noAuth && !codex ? (
              <button
                type="button"
                className="ghost small"
                data-testid="set-key"
                disabled={pendingKey !== null}
                onClick={(event) => void promptKey(event, row.id)}
              >
                {pendingKey === row.id ? vi.models.waitingDialog : vi.models.enterKey}
              </button>
            ) : null}
            <button
              type="button"
              className="ghost small"
              data-testid={codex ? "codex-quota" : "test-key"}
              disabled={codex && !row.hasKey}
              onClick={(event) => void testKey(event, row)}
            >
              {codex ? vi.models.codex.check : row.noAuth ? vi.models.testConnection : vi.models.testKey}
            </button>
            {!row.noAuth && row.hasKey ? (
              <button
                type="button"
                className="ghost small danger"
                data-testid={codex ? "codex-logout" : "delete-key"}
                onClick={(event) => {
                  closeMenu(event);
                  setConfirmDelete(row.id);
                }}
              >
                {codex ? vi.models.codex.signOut : vi.models.deleteKey}
              </button>
            ) : null}
            {!search ? (
              <button
                type="button"
                className="ghost small"
                data-testid="refresh-provider-catalog"
                disabled={refreshing === row.id || (codex && !row.hasKey)}
                onClick={(event) => {
                  closeMenu(event);
                  void refreshCatalog(row.id);
                }}
              >
                {refreshing === row.id ? vi.models.refreshing : vi.models.refreshCatalog}
              </button>
            ) : null}
            {!row.builtin ? (
              <button
                type="button"
                className="ghost small"
                data-testid="edit-provider"
                onClick={(event) => startEditProvider(event, row)}
              >
                {vi.models.editProvider}
              </button>
            ) : null}
            {!row.builtin ? (
              <button
                type="button"
                className="ghost small danger"
                data-testid="remove-provider"
                onClick={(event) => {
                  closeMenu(event);
                  setConfirmRemove(row.id);
                }}
              >
                {vi.models.removeProvider}
              </button>
            ) : null}
          </div>
        </details>
        {confirmDelete === row.id ? (
          <div className="confirm-row provider-confirm" data-testid="provider-confirm-delete">
            <span>{codex ? vi.models.codex.confirmSignOut : vi.models.confirmDeleteKey}</span>
            <button
              type="button"
              className="danger small"
              onClick={() => void deleteKey(row.id)}
            >
              {vi.models.confirm}
            </button>
            <button type="button" className="ghost small" onClick={() => setConfirmDelete(null)}>
              {vi.models.cancel}
            </button>
          </div>
        ) : null}
        {confirmRemove === row.id ? (
          <div className="confirm-row provider-confirm">
            <span>{vi.models.confirmRemoveProvider}</span>
            <button
              type="button"
              className="danger small"
              onClick={() => void removeProvider(row.id)}
            >
              {vi.models.confirm}
            </button>
            <button type="button" className="ghost small" onClick={() => setConfirmRemove(null)}>
              {vi.models.cancel}
            </button>
          </div>
        ) : null}
        {entry ? (
          <p
            className={`provider-message${entry.tone === "error" ? " error-text" : " muted"}`}
            data-testid="provider-test-result"
            role={entry.tone === "error" ? "alert" : "status"}
            data-tone={entry.tone}
          >
            {entry.text}
          </p>
        ) : null}
      </li>
    );
  }

  return (
    <section className="panel providers-panel" data-testid="providers-panel">
      <div className="panel-heading">
        <h2><Server size={17} aria-hidden="true" />{vi.models.providersPanel}</h2>
        <button
          type="button"
          className="ghost icon-button"
          data-testid="refresh-catalog"
          aria-label={vi.models.refresh}
          title={vi.models.refresh}
          disabled={loading}
          onClick={() => void onReload()}
        >
          <RefreshCw size={14} className={loading ? "is-spinning" : undefined} aria-hidden="true" />
        </button>
      </div>
      {mainRows.length === 0 ? (
        <p className="muted">{vi.models.noProviders}</p>
      ) : (
        <ul className="provider-list">{mainRows.map((row) => providerItem(row, false))}</ul>
      )}
      <h3 className="provider-group-title"><Globe size={16} aria-hidden="true" />{vi.models.searchGroup}</h3>
      <ul className="provider-list">
        {searchRows.map((row) => providerItem(row, true))}
      </ul>

      <details
        ref={formDetailsRef}
        className="provider-add"
        data-testid="add-provider"
        open={formOpen}
        onToggle={(event) => {
          const next = event.currentTarget.open;
          setFormOpen(next);
          if (!next && editingId !== null) {
            setEditingId(null);
            setForm(EMPTY_FORM);
            setFormErrors({});
          }
        }}
      >
        <summary>
          {editingId ? <Pencil size={15} aria-hidden="true" /> : <Plus size={16} aria-hidden="true" />}
          {editingId ? vi.models.editProviderTitle(editingId) : vi.models.addProvider}
          <ChevronDown size={14} aria-hidden="true" />
        </summary>
        <form
          className="provider-form"
          onSubmit={(event) => {
            event.preventDefault();
            void saveProvider();
          }}
        >
          <label>
            <span>{vi.models.providerId}</span>
            <input
              value={form.id}
              disabled={editingId !== null}
              onChange={(event) => updateForm("id", event.target.value)}
              placeholder="my-provider"
              aria-invalid={formErrors.id !== undefined}
            />
            <span className="muted">{vi.models.providerIdHint}</span>
          </label>
          <label>
            <span>{vi.models.providerName}</span>
            <input
              value={form.name}
              onChange={(event) => updateForm("name", event.target.value)}
              aria-invalid={formErrors.name !== undefined}
            />
          </label>
          <label>
            <span>{vi.models.protocol}</span>
            <Select<Protocol>
              value={form.protocol}
              options={PROTOCOL_OPTIONS}
              onChange={(protocol) => setPrimaryProtocol(protocol)}
            />
          </label>
          <div className="protocol-picker" data-testid="provider-protocols-picker">
            <div className="protocol-picker-head">
              <span>{vi.models.supportedProtocols}</span>
              <button
                type="button"
                className="ghost small protocol-picker-all"
                data-testid="toggle-all-protocols"
                onClick={toggleAllProtocols}
              >
                {ALL_PROTOCOLS.every((p) =>
                  normalizeProtocols(form.protocol, form.protocols).includes(p),
                )
                  ? vi.models.primaryOnlyProtocols
                  : vi.models.selectAllProtocols}
              </button>
            </div>
            <div className="protocol-chips" role="group" aria-label={vi.models.supportedProtocols}>
              {ALL_PROTOCOLS.map((protocol) => {
                const selectedList = normalizeProtocols(form.protocol, form.protocols);
                const isPrimary = protocol === form.protocol;
                const isChecked = selectedList.includes(protocol);
                return (
                  <button
                    key={protocol}
                    type="button"
                    className={`protocol-chip${isChecked ? " is-active" : ""}${isPrimary ? " is-primary" : ""}`}
                    data-testid={`protocol-chip-${protocol}`}
                    aria-pressed={isChecked}
                    disabled={isPrimary}
                    title={vi.models.protocols[protocol]}
                    onClick={() => toggleSupportedProtocol(protocol)}
                  >
                    {isChecked ? <Check size={12} aria-hidden="true" /> : null}
                    <span>{vi.models.protocolsShort[protocol]}</span>
                    {isPrimary ? (
                      <span className="protocol-primary-tag">{vi.models.primaryBadge}</span>
                    ) : null}
                  </button>
                );
              })}
            </div>
            <span className="muted">{vi.models.supportedProtocolsHint}</span>
          </div>
          <label>
            <span>{vi.models.baseUrl}</span>
            <input
              value={form.base_url}
              onChange={(event) => updateForm("base_url", event.target.value)}
              placeholder="https://api.example.com/v1"
              aria-invalid={formErrors.base_url !== undefined}
            />
            <span className="muted">{vi.models.baseUrlHint}</span>
          </label>
          <label>
            <span>{vi.models.auth}</span>
            <Select<AuthKind>
              value={form.auth}
              options={AUTH_OPTIONS}
              onChange={(auth) => updateForm("auth", auth)}
            />
          </label>
          <div className="form-errors">
            {Object.values(formErrors).map((errorKey) => {
              const text = formErrorText(errorKey);
              return text ? (
                <p key={errorKey} className="error-text">
                  {text}
                </p>
              ) : null;
            })}
          </div>
          <div className="provider-form-actions">
            <button type="submit" className="primary" disabled={formBusy}>
              {formBusy
                ? vi.models.saving
                : editingId
                  ? vi.models.saveChanges
                  : vi.models.saveProvider}
            </button>
            {editingId ? (
              <button
                type="button"
                className="ghost"
                disabled={formBusy}
                onClick={cancelEditProvider}
              >
                {vi.models.cancel}
              </button>
            ) : null}
          </div>
          {formMessage ? <p className="muted">{formMessage}</p> : null}
        </form>
      </details>
    </section>
  );
}
