import {
  Check, ChevronDown, Globe, HardDrive, KeyRound, MoreHorizontal, Plus, RefreshCw, Server,
} from "lucide-react";
import { useState, type MouseEvent } from "react";
import type {
  AuthKind,
  CredentialStatus,
  ModelCatalogEntry,
  Protocol,
  ProviderInfo,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { healthDotClass } from "./picker";
import { ProviderLogo } from "./ProviderLogo";
import {
  SEARCH_PROVIDER_IDS,
  credentialErrorLabel,
  isSearchProvider,
  providerRows,
  providerTestText,
  validateProviderForm,
  type ProviderFormErrors,
  type ProviderFormValues,
  type ProviderRow,
} from "./providers";

const WAIT_TIMEOUT_MS = 300_000;

const PROTOCOL_OPTIONS: { value: Protocol; label: string }[] = [
  { value: "openai_chat", label: vi.models.protocols.openai_chat },
  { value: "openai_responses", label: vi.models.protocols.openai_responses },
  { value: "anthropic_messages", label: vi.models.protocols.anthropic_messages },
];

const AUTH_OPTIONS: { value: AuthKind; label: string }[] = [
  { value: "bearer", label: vi.models.authKinds.bearer },
  { value: "x-api-key", label: vi.models.authKinds["x-api-key"] },
];

const EMPTY_FORM: ProviderFormValues = {
  id: "",
  name: "",
  protocol: "openai_chat",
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
  onReload,
  selectedProviderId = null,
  onSelectProvider,
}: {
  providers: ProviderInfo[];
  credentials: CredentialStatus[];
  models: ModelCatalogEntry[];
  onReload: () => void;
  selectedProviderId?: string | null;
  onSelectProvider?: (id: string | null) => void;
}) {
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [message, setMessage] = useState<
    Record<string, { text: string; tone: "ok" | "error" } | undefined>
  >({});
  const [testHealth, setTestHealth] = useState<Record<string, ProviderRow["health"]>>({});
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState<string | null>(null);
  const [form, setForm] = useState<ProviderFormValues>(EMPTY_FORM);
  const [formErrors, setFormErrors] = useState<ProviderFormErrors>({});
  const [formBusy, setFormBusy] = useState(false);
  const [formMessage, setFormMessage] = useState<string | null>(null);

  const mainRows = providerRows(
    providers.filter((provider) => !isSearchProvider(provider.id)),
    credentials,
    models,
  );
  const keyStatus = new Map(credentials.map((entry) => [entry.provider_id, entry.has_key]));
  const searchRows: ProviderRow[] = SEARCH_PROVIDER_IDS.map((id) => ({
    id,
    name: vi.models.searchProviders[id],
    baseUrl: "",
    builtin: true,
    hasKey: keyStatus.get(id) ?? false,
    noAuth: false,
    modelCount: 0,
    health: testHealth[id] ?? "unknown",
  }));

  function setRowMessage(id: string, text: string, tone: "ok" | "error"): void {
    setMessage((current) => ({ ...current, [id]: { text, tone } }));
  }

  async function promptKey(event: MouseEvent<HTMLButtonElement>, id: string) {
    closeMenu(event);
    setPendingKey(id);
    setRowMessage(id, vi.models.waitingDialog, "ok");
    const timeout = setTimeout(() => {
      setRowMessage(id, vi.models.waitingTimeout, "error");
    }, WAIT_TIMEOUT_MS);
    try {
      const result = await activeHost().call("credentials/prompt", { provider_id: id });
      if (result.stored) {
        await onReload();
        setRowMessage(id, vi.models.keyStored, "ok");
      } else {
        setRowMessage(
          id,
          credentialErrorLabel(result.error_code) ?? vi.models.keyNotStored,
          "error",
        );
      }
    } catch {
      setRowMessage(id, vi.models.promptFailed, "error");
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
      setRowMessage(row.id, providerTestText(result), result.ok ? "ok" : "error");
      if (isSearchProvider(row.id)) {
        setTestHealth((current) => ({
          ...current,
          [row.id]: result.ok ? "healthy" : "open",
        }));
      }
    } catch {
      setRowMessage(row.id, vi.models.testFailed, "error");
    }
  }

  async function deleteKey(id: string) {
    setConfirmDelete(null);
    try {
      await activeHost().call("credentials/delete", { provider_id: id });
      await onReload();
      setRowMessage(id, vi.models.keyDeleted, "ok");
    } catch {
      setRowMessage(id, vi.models.deleteFailed, "error");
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

  async function saveProvider() {
    const errors = validateProviderForm(form);
    setFormErrors(errors);
    if (Object.keys(errors).length > 0) return;
    setFormBusy(true);
    setFormMessage(null);
    try {
      await activeHost().call("providers/upsert", {
        id: form.id,
        name: form.name.trim(),
        protocol: form.protocol,
        base_url: form.base_url.trim(),
        auth: form.auth,
      });
      await onReload();
      setForm(EMPTY_FORM);
      setFormErrors({});
      setFormMessage(vi.models.providerSaved);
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
    const entry = message[row.id];
    const KeyIcon = row.noAuth ? HardDrive : row.hasKey ? Check : KeyRound;
    const selectable = !search && onSelectProvider !== undefined;
    const selected = selectable && selectedProviderId === row.id;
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
        <span className="provider-row-main" title={[row.id, row.baseUrl].filter(Boolean).join(" · ")}>
          <strong>{row.name}</strong>
          {!search && (
            <span className="provider-count">
              {!row.builtin && <>{row.id} · </>}
              <span data-testid="provider-model-count">{vi.models.modelCount(row.modelCount)}</span>
            </span>
          )}
        </span>
        <span
          className="key-state"
          data-testid="key-state"
          data-has-key={row.hasKey}
          data-auth={row.noAuth ? "none" : row.hasKey ? "stored" : "missing"}
        >
          <KeyIcon size={13} aria-hidden="true" />
          {row.noAuth
            ? vi.models.authKinds.none
            : row.hasKey
              ? vi.models.keyPresent
              : vi.models.keyMissing}
        </span>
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
            <button
              type="button"
              className="ghost small"
              data-testid="set-key"
              disabled={pendingKey === row.id}
              onClick={(event) => void promptKey(event, row.id)}
            >
              {pendingKey === row.id ? vi.models.waitingDialog : vi.models.enterKey}
            </button>
            <button
              type="button"
              className="ghost small"
              data-testid="test-key"
              onClick={(event) => void testKey(event, row)}
            >
              {vi.models.testKey}
            </button>
            {row.hasKey ? (
              <button
                type="button"
                className="ghost small danger"
                data-testid="delete-key"
                onClick={(event) => {
                  closeMenu(event);
                  setConfirmDelete(row.id);
                }}
              >
                {vi.models.deleteKey}
              </button>
            ) : null}
            {!search ? (
              <button
                type="button"
                className="ghost small"
                data-testid="refresh-provider-catalog"
                disabled={refreshing === row.id}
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
                className="ghost small danger"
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
            <span>{vi.models.confirmDeleteKey}</span>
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
          onClick={() => void onReload()}
        >
          <RefreshCw size={14} aria-hidden="true" />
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

      <details className="provider-add" data-testid="add-provider">
        <summary>
          <Plus size={16} aria-hidden="true" />{vi.models.addProvider}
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
            <select
              value={form.protocol}
              onChange={(event) => updateForm("protocol", event.target.value as Protocol)}
            >
              {PROTOCOL_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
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
            <select
              value={form.auth}
              onChange={(event) => updateForm("auth", event.target.value as AuthKind)}
            >
              {AUTH_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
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
          <button type="submit" className="primary" disabled={formBusy}>
            {formBusy ? vi.models.saving : vi.models.saveProvider}
          </button>
          {formMessage ? <p className="muted">{formMessage}</p> : null}
        </form>
      </details>
    </section>
  );
}
