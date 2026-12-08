import { useCallback, useEffect, useState } from "react";
import type {
  AuthKind,
  CredentialStatus,
  ModelCatalogEntry,
  Protocol,
  ProviderInfo,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useCatalogStore } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
import { useSettingsStore } from "../../state/settingsStore";
import { ModelSelectors } from "../settings/ModelSelectors";
import { UsageView } from "./UsageView";
import {
  validateProviderForm,
  type ProviderFormErrors,
  type ProviderFormValues,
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

export function ModelsView() {
  const catalogRevision = useHostStore((state) => state.catalogRevision);
  const credentialRevision = useHostStore((state) => state.credentialRevision);
  const setCatalog = useCatalogStore((state) => state.setModels);
  const loadSettings = useSettingsStore((state) => state.load);
  const [tab, setTab] = useState<"providers" | "usage">("providers");
  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [credentials, setCredentials] = useState<CredentialStatus[]>([]);
  const [models, setModels] = useState<ModelCatalogEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [keyError, setKeyError] = useState<Record<string, string | undefined>>({});
  const [confirmKey, setConfirmKey] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState<string | null>(null);
  const [refreshMessage, setRefreshMessage] = useState<string | null>(null);
  const [form, setForm] = useState<ProviderFormValues>(EMPTY_FORM);
  const [formErrors, setFormErrors] = useState<ProviderFormErrors>({});
  const [formBusy, setFormBusy] = useState(false);
  const [formMessage, setFormMessage] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [providersResult, credentialsResult, modelsResult] = await Promise.all([
        activeHost().call("providers/list", {}),
        activeHost().call("credentials/status", {}),
        activeHost().call("models/list", {}),
      ]);
      setProviders(providersResult.providers);
      setCredentials(credentialsResult);
      setModels(modelsResult.models);
      setCatalog(modelsResult.models);
    } catch {
      setError(vi.models.loadFailed);
    } finally {
      setLoading(false);
    }
  }, [setCatalog]);

  useEffect(() => {
    void load();
  }, [load, catalogRevision, credentialRevision]);

  useEffect(() => {
    try {
      void loadSettings(activeHost());
    } catch {
      // Runtime loads settings at startup; this is only a refresh.
    }
  }, [loadSettings]);

  const keyStatus = new Map(credentials.map((entry) => [entry.provider_id, entry.has_key]));

  async function setKey(providerId: string) {
    setPendingKey(providerId);
    setKeyError((current) => ({ ...current, [providerId]: undefined }));
    const timeout = setTimeout(() => {
      setKeyError((current) => ({ ...current, [providerId]: vi.models.waitingTimeout }));
    }, WAIT_TIMEOUT_MS);
    try {
      const result = await activeHost().call("credentials/prompt", {
        provider_id: providerId,
      });
      if (result.stored) {
        setKeyError((current) => ({ ...current, [providerId]: undefined }));
        setRefreshMessage(vi.models.keyStored);
        await load();
      } else {
        setKeyError((current) => ({ ...current, [providerId]: vi.models.keyNotStored }));
      }
    } catch {
      setKeyError((current) => ({ ...current, [providerId]: vi.models.promptFailed }));
    } finally {
      clearTimeout(timeout);
      setPendingKey(null);
    }
  }

  async function deleteKey(providerId: string) {
    setConfirmKey(null);
    try {
      await activeHost().call("credentials/delete", { provider_id: providerId });
      await load();
      setRefreshMessage(vi.models.keyDeleted);
    } catch {
      setKeyError((current) => ({ ...current, [providerId]: vi.models.deleteFailed }));
    }
  }

  async function refreshCatalog(providerId: string) {
    setRefreshing(providerId);
    setRefreshMessage(null);
    try {
      const refreshed = await activeHost().call("models/refresh", { provider_id: providerId });
      const result = await activeHost().call("models/list", {});
      setModels(result.models);
      setCatalog(result.models);
      setRefreshMessage(vi.models.refreshed(Number(refreshed.models)));
    } catch {
      setRefreshMessage(vi.models.refreshFailed);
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
      await load();
      setForm(EMPTY_FORM);
      setFormErrors({});
      setFormMessage(vi.models.providerSaved);
    } catch {
      setFormMessage(vi.models.formSubmitFailed);
    } finally {
      setFormBusy(false);
    }
  }

  async function removeProvider(providerId: string) {
    setConfirmRemove(null);
    try {
      await activeHost().call("providers/remove", { id: providerId });
      await load();
    } catch {
      setFormMessage(vi.models.providerRemoveFailed);
    }
  }

  const query = search.trim().toLowerCase();
  const filtered = models.filter((model) => {
    if (query.length === 0) return true;
    return (
      model.provider_id.toLowerCase().includes(query) ||
      model.model_id.toLowerCase().includes(query) ||
      model.display_name.toLowerCase().includes(query)
    );
  });

  function updateForm<K extends keyof ProviderFormValues>(key: K, value: ProviderFormValues[K]) {
    setForm((current) => ({ ...current, [key]: value }));
    setFormErrors((current) => ({ ...current, [key]: undefined }));
  }

  return (
    <section className="page models-view" aria-label={vi.models.ariaLabel} data-testid="models-view">
      <header className="page-header">
        <div>
          <h1>{vi.models.title}</h1>
          <p className="muted">{vi.models.title}</p>
        </div>
        <div className="segmented" role="group" aria-label={vi.models.title}>
          <button
            type="button"
            className={`ghost small${tab === "providers" ? " is-active" : ""}`}
            data-testid="providers-tab"
            aria-pressed={tab === "providers"}
            onClick={() => setTab("providers")}
          >
            {vi.models.providersTab}
          </button>
          <button
            type="button"
            className={`ghost small${tab === "usage" ? " is-active" : ""}`}
            data-testid="usage-tab"
            aria-pressed={tab === "usage"}
            onClick={() => setTab("usage")}
          >
            {vi.models.usageTab}
          </button>
        </div>
      </header>

      {error ? <p className="error-text">{error}</p> : null}
      {loading ? <p className="muted">{vi.common.loading}</p> : null}

      {tab === "usage" ? (
        <UsageView />
      ) : (
        <>
          <section className="panel">
            <h2>{vi.settings.defaultModel}</h2>
            <ModelSelectors />
          </section>

          <section className="panel">
            <h2>{vi.models.providers}</h2>
            {providers.length === 0 && !loading ? (
              <p className="muted">{vi.models.noModels}</p>
            ) : (
              <ul className="provider-list">
                {providers.map((provider) => {
                  const builtIn = provider.builtin;
                  const hasKey = keyStatus.get(provider.id) ?? false;
                  return (
                    <li
                      key={provider.id}
                      className="provider-card"
                      data-testid="provider-card"
                      data-provider-id={provider.id}
                    >
                      <div className="provider-main">
                        <strong>{provider.name}</strong>
                        <span className="muted">{provider.id}</span>
                        <span className="badge">{builtIn ? vi.models.builtIn : vi.models.custom}</span>
                      </div>
                      <div className="provider-meta">
                        <code>{provider.base_url}</code>
                        <span className="muted">{vi.models.protocols[provider.protocol]}</span>
                      </div>
                      <span
                        className={`key-state${hasKey ? " has-key" : ""}`}
                        data-testid="key-state"
                        data-has-key={hasKey}
                      >
                        {hasKey ? vi.models.keyPresent : vi.models.keyMissing}
                      </span>
                      <div className="provider-actions">
                        <button
                          type="button"
                          className="ghost small"
                          data-testid="set-key"
                          onClick={() => void setKey(provider.id)}
                          disabled={pendingKey === provider.id}
                        >
                          {pendingKey === provider.id ? vi.models.waitingDialog : vi.models.setKey}
                        </button>
                        {hasKey ? (
                          confirmKey === provider.id ? (
                            <span className="confirm-row">
                              <span>{vi.models.confirmDeleteKey}</span>
                              <button
                                type="button"
                                className="danger small"
                                onClick={() => void deleteKey(provider.id)}
                              >
                                {vi.models.confirm}
                              </button>
                              <button
                                type="button"
                                className="ghost small"
                                onClick={() => setConfirmKey(null)}
                              >
                                {vi.models.cancel}
                              </button>
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="ghost small danger"
                              onClick={() => setConfirmKey(provider.id)}
                            >
                              {vi.models.deleteKey}
                            </button>
                          )
                        ) : null}
                        <button
                          type="button"
                          className="ghost small"
                          data-testid="refresh-catalog"
                          onClick={() => void refreshCatalog(provider.id)}
                          disabled={refreshing === provider.id}
                        >
                          {refreshing === provider.id
                            ? vi.models.refreshing
                            : vi.models.refreshCatalog}
                        </button>
                        {!builtIn ? (
                          confirmRemove === provider.id ? (
                            <span className="confirm-row">
                              <span>{vi.models.confirmRemoveProvider}</span>
                              <button
                                type="button"
                                className="danger small"
                                onClick={() => void removeProvider(provider.id)}
                              >
                                {vi.models.confirm}
                              </button>
                              <button
                                type="button"
                                className="ghost small"
                                onClick={() => setConfirmRemove(null)}
                              >
                                {vi.models.cancel}
                              </button>
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="ghost small danger"
                              onClick={() => setConfirmRemove(provider.id)}
                            >
                              {vi.models.removeProvider}
                            </button>
                          )
                        ) : null}
                      </div>
                      {keyError[provider.id] ? (
                        <p className="error-text">{keyError[provider.id]}</p>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            )}
            {refreshMessage ? <p className="muted">{refreshMessage}</p> : null}
          </section>

          <section className="panel">
            <h2>{vi.models.addProvider}</h2>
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
                  onChange={(event) =>
                    updateForm("protocol", event.target.value as Protocol)
                  }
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
          </section>

          <section className="panel">
            <h2>{vi.models.catalog}</h2>
            <label className="search-field">
              <span>{vi.models.search}</span>
              <input
                value={search}
                placeholder={vi.models.searchPlaceholder}
                onChange={(event) => setSearch(event.target.value)}
                type="search"
              />
            </label>
            {filtered.length === 0 ? (
              <p className="muted">{vi.models.noModels}</p>
            ) : (
              <table className="catalog-table">
                <thead>
                  <tr>
                    <th scope="col">{vi.models.provider}</th>
                    <th scope="col">{vi.models.model}</th>
                    <th scope="col">{vi.models.contextWindow}</th>
                    <th scope="col">{vi.models.maxOutput}</th>
                    <th scope="col">{vi.models.tools}</th>
                    <th scope="col">{vi.models.reasoning}</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((model) => (
                    <tr key={`${model.provider_id}/${model.model_id}`}>
                      <td>{model.provider_id}</td>
                      <td>
                        <strong>{model.display_name}</strong>
                        <code className="model-id">{model.model_id}</code>
                      </td>
                      <td>
                        {model.context_window === undefined
                          ? vi.models.unknownContext
                          : Number(model.context_window).toLocaleString("vi-VN")}
                      </td>
                      <td>
                        {model.max_output_tokens === undefined
                          ? vi.models.unknownOutput
                          : Number(model.max_output_tokens).toLocaleString("vi-VN")}
                      </td>
                      <td>{model.supports_tools ? vi.models.yes : vi.models.no}</td>
                      <td>{model.supports_reasoning ? vi.models.yes : vi.models.no}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>
        </>
      )}
    </section>
  );
}
