import { CheckCheck, ChevronLeft, ChevronRight, RefreshCw, Search, X } from "lucide-react";
import { useState } from "react";
import type { ModelCatalogEntry, ModelPrice, ProviderInfo } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import { Select } from "../../ui/Select";
import { modelRefKey } from "./autoModel";
import { ProviderLogo } from "./ProviderLogo";
import { CODEX_ID } from "./providers";
import {
  disableAllModels,
  isFree,
  selectFreeModels,
  setModelEnabled,
  useDisabledKeys,
} from "../../state/catalogStore";

const PAGE_SIZE = 12;

export type PriceFilter = "" | "free" | "paid" | "unknown" | "codex";
export type StatusFilter = "" | "on" | "off";

export interface CatalogFilterState {
  query: string;
  provider: string;
  price: PriceFilter;
  status: StatusFilter;
}

type SelectionAction =
  | { kind: "free" }
  | { kind: "none" }
  | { kind: "toggle"; model: ModelCatalogEntry; enabled: boolean };

export function modelPriceCategory(model: ModelCatalogEntry): Exclude<PriceFilter, ""> {
  if (model.provider_id === CODEX_ID) return "codex";
  if (isFree(model)) return "free";
  if (model.price) return "paid";
  return "unknown";
}

export function filterCatalogModels(
  models: readonly ModelCatalogEntry[],
  providerNames: ReadonlyMap<string, string>,
  disabled: ReadonlySet<string>,
  filters: CatalogFilterState,
): ModelCatalogEntry[] {
  const terms = filters.query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  return models.filter((m) => {
    if (filters.provider && filters.provider !== m.provider_id) return false;
    if (filters.price && modelPriceCategory(m) !== filters.price) return false;
    if (filters.status && disabled.has(modelRefKey(m)) !== (filters.status === "off")) return false;
    if (terms.length === 0) return true;
    const text = `${m.provider_id}/${m.model_id} ${m.display_name} ${providerNames.get(m.provider_id) ?? ""}`.toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}

export function formatContextWindow(tokens: number | undefined): string | null {
  if (tokens === undefined || !Number.isFinite(tokens) || tokens <= 0) return null;
  if (tokens >= 1_000_000) {
    const millions = tokens / 1_000_000;
    return `${Number.isInteger(millions) ? millions : Number(millions.toFixed(1))}M`;
  }
  if (tokens >= 1_000) {
    return `${Math.round(tokens / 1_000)}K`;
  }
  return String(tokens);
}

export function formatCompactPrice(price: ModelPrice): string {
  return vi.models.pricePerMtok(price.input_usd_per_mtok, price.output_usd_per_mtok);
}

export function ModelCatalog({ models, providers, reload, loading }: {
  models: ModelCatalogEntry[];
  providers: ProviderInfo[];
  reload: () => unknown;
  loading: boolean;
}) {
  const disabled = useDisabledKeys();
  const [query, setQuery] = useState("");
  const [provider, setProvider] = useState("");
  const [price, setPrice] = useState<PriceFilter>("");
  const [status, setStatus] = useState<StatusFilter>("");
  const [page, setPage] = useState(0);
  const [pending, setPending] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; tone: "ok" | "error" } | null>(null);
  const names = new Map(providers.map((p) => [p.id, p.name]));
  const results = filterCatalogModels(models, names, disabled, { query, provider, price, status });
  const isFiltered = query.trim().length > 0 || provider !== "" || price !== "" || status !== "";
  const targetModels = isFiltered ? results : models;
  const pages = Math.max(1, Math.ceil(results.length / PAGE_SIZE));
  const current = Math.min(page, pages - 1);
  const start = current * PAGE_SIZE;

  const freeCount = targetModels.filter(isFree).length;
  const enabledCount = targetModels.filter((m) => !disabled.has(modelRefKey(m))).length;
  const hasFree = freeCount > 0;
  const hasEnabled = enabledCount > 0;

  async function applySelection(action: SelectionAction) {
    setPending(true);
    setFeedback(null);
    try {
      await useSettingsStore.getState().updateFresh(activeHost(), (settings) => {
        if (action.kind === "toggle") return setModelEnabled(settings, action.model, action.enabled);
        if (action.kind === "none") return disableAllModels(settings, targetModels);
        return selectFreeModels(settings, targetModels);
      });
    } catch {
      setFeedback({ text: vi.models.toggleFailed, tone: "error" });
    } finally {
      setPending(false);
    }
  }

  async function refreshFromRemote() {
    setRefreshing(true);
    setFeedback(null);
    try {
      const result = await activeHost().call(
        "models/refresh",
        provider ? { provider_id: provider } : {},
      );
      await reload();
      setFeedback({ text: vi.models.refreshed(Number(result.models)), tone: "ok" });
    } catch {
      setFeedback({ text: vi.models.refreshFailed, tone: "error" });
    } finally {
      setRefreshing(false);
    }
  }

  const refreshLabel = provider
    ? vi.models.refreshCatalogProvider(names.get(provider) ?? provider)
    : vi.models.refreshCatalog;

  return (
    <section className="panel model-catalog" data-testid="model-catalog">
      <div className="panel-heading">
        <h2>{vi.models.catalog}</h2>
        <button
          type="button"
          className="ghost icon-button"
          data-testid="refresh-model-catalog"
          aria-label={refreshLabel}
          title={refreshLabel}
          disabled={loading || refreshing}
          onClick={() => void refreshFromRemote()}
        >
          <RefreshCw size={15} className={refreshing ? "is-spinning" : undefined} aria-hidden="true" />
        </button>
      </div>
      <div className="catalog-actions">
        <div className="catalog-bulk-buttons">
          <button
            type="button"
            className="ghost small catalog-bulk-free"
            disabled={loading || pending || refreshing || !hasFree}
            data-testid="select-all-free"
            onClick={() => void applySelection({ kind: "free" })}
          >
            <CheckCheck size={15} aria-hidden="true" />
            <span>
              {isFiltered ? vi.models.selectFreeFiltered(freeCount) : vi.models.selectFree}
            </span>
          </button>
          <button
            type="button"
            className="ghost small catalog-bulk-clear"
            disabled={loading || pending || refreshing || !hasEnabled}
            data-testid="deselect-all-models"
            onClick={() => void applySelection({ kind: "none" })}
          >
            <X size={15} aria-hidden="true" />
            <span>
              {isFiltered ? vi.models.deselectFiltered(enabledCount) : vi.models.deselectAll}
            </span>
          </button>
        </div>
        <p className="catalog-free-hint">{vi.models.freeHint}</p>
      </div>
      <div className="catalog-filters">
        <label className="model-search">
          <Search size={15} />
          <input
            type="search"
            aria-label={vi.models.search}
            placeholder={vi.models.searchPlaceholder}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setPage(0);
            }}
          />
        </label>
        <Select
          size="sm"
          aria-label={vi.models.provider}
          data-testid="catalog-provider-filter"
          value={provider}
          options={[
            { value: "", label: vi.models.allProviders },
            ...[...new Set(models.map((m) => m.provider_id))].map((id) => ({
              value: id,
              label: names.get(id) ?? id,
            })),
          ]}
          onChange={(next) => {
            setProvider(next);
            setPage(0);
          }}
        />
        <Select<PriceFilter>
          size="sm"
          aria-label={vi.models.priceFilter}
          data-testid="catalog-price-filter"
          value={price}
          options={[
            { value: "", label: vi.models.allPrices },
            { value: "free", label: vi.models.freeOrLocal, tone: "success" },
            { value: "paid", label: vi.models.paid, tone: "accent" },
            { value: "codex", label: vi.models.codex.quota, tone: "accent" },
            { value: "unknown", label: vi.models.unknownPrice, tone: "muted" },
          ]}
          onChange={(next) => {
            setPrice(next);
            setPage(0);
          }}
        />
        <Select<StatusFilter>
          size="sm"
          aria-label={vi.models.status}
          data-testid="catalog-status-filter"
          value={status}
          options={[
            { value: "", label: vi.models.all },
            { value: "on", label: vi.models.enabled, tone: "success" },
            { value: "off", label: vi.models.disabled, tone: "muted" },
          ]}
          onChange={(next) => {
            setStatus(next);
            setPage(0);
          }}
        />
      </div>
      {feedback && (
        <p
          className={feedback.tone === "error" ? "error-text catalog-feedback" : "muted catalog-feedback"}
          role={feedback.tone === "error" ? "alert" : "status"}
          data-testid="catalog-feedback"
        >
          {feedback.text}
        </p>
      )}
      <ul className="provider-list">
        {results.slice(start, start + PAGE_SIZE).map((model) => {
          const key = modelRefKey(model);
          const enabled = !disabled.has(key);
          const name = names.get(model.provider_id) ?? model.provider_id;
          const contextText = formatContextWindow(model.context_window);
          const showModelId = model.model_id !== model.display_name;
          const priceTone = model.local || model.free
            ? "is-free"
            : model.price
              ? "is-paid"
              : "is-unknown";
          const priceLabel = model.provider_id === CODEX_ID ? vi.models.codex.quota : model.local
            ? vi.chat.modelLocal
            : model.free
              ? vi.chat.modelFree
              : model.price
                ? formatCompactPrice(model.price)
                : vi.models.unknownPrice;
          return (
            <li className="catalog-row" key={key} data-enabled={enabled} data-testid="catalog-row">
              <ProviderLogo id={model.provider_id} />
              <span className="provider-row-main" title={model.model_id}>
                <span className="catalog-row-title">
                  <strong>{model.display_name}</strong>
                  {showModelId ? (
                    <code className="catalog-model-id">{model.model_id}</code>
                  ) : null}
                </span>
                <span className="catalog-meta">
                  <span className="provider-count">{name}</span>
                  <span className={`catalog-price ${priceTone}`}>{priceLabel}</span>
                  {contextText ? (
                    <span className="catalog-badge" title={vi.models.contextWindow}>
                      {contextText}
                    </span>
                  ) : null}
                  {model.supports_tools ? (
                    <span className="catalog-badge">{vi.models.tools}</span>
                  ) : null}
                  {model.supports_reasoning ? (
                    <span className="catalog-badge is-reasoning">{vi.models.reasoning}</span>
                  ) : null}
                  {model.rate_limit &&
                  (model.rate_limit.daily_exhausted ||
                    (model.rate_limit.cooldown_until_ms !== undefined &&
                      Number(model.rate_limit.cooldown_until_ms) > Date.now()) ||
                    model.rate_limit.rpd_limit !== undefined ||
                    model.rate_limit.rpm_limit !== undefined ||
                    Number(model.rate_limit.rpd_used) > 0) ? (
                    <span
                      className={`catalog-badge${
                        model.rate_limit.daily_exhausted
                          ? " is-rate-danger"
                          : model.rate_limit.cooldown_until_ms !== undefined &&
                              Number(model.rate_limit.cooldown_until_ms) > Date.now()
                            ? " is-rate-warn"
                            : ""
                      }`}
                      data-testid="catalog-rate-badge"
                    >
                      {model.rate_limit.daily_exhausted
                        ? vi.models.rateLimits.dailyExhausted
                        : model.rate_limit.cooldown_until_ms !== undefined &&
                            Number(model.rate_limit.cooldown_until_ms) > Date.now()
                          ? vi.models.rateLimits.coolingDown(
                              Math.ceil((Number(model.rate_limit.cooldown_until_ms) - Date.now()) / 1000),
                            )
                          : model.rate_limit.rpd_limit !== undefined ||
                              Number(model.rate_limit.rpd_used) > 0
                            ? vi.models.rateLimits.compactRpd(
                                Number(model.rate_limit.rpd_used),
                                model.rate_limit.rpd_limit === undefined
                                  ? undefined
                                  : Number(model.rate_limit.rpd_limit),
                              )
                            : vi.models.rateLimits.compactRpm(
                                Number(model.rate_limit.rpm_used),
                                model.rate_limit.rpm_limit === undefined
                                  ? undefined
                                  : Number(model.rate_limit.rpm_limit),
                              )}
                    </span>
                  ) : null}
                </span>
              </span>
              <input
                type="checkbox"
                role="switch"
                aria-label={vi.models.toggle(name + " / " + model.model_id)}
                checked={enabled}
                disabled={pending || refreshing}
                onChange={(e) => void applySelection({ kind: "toggle", model, enabled: e.target.checked })}
              />
            </li>
          );
        })}
      </ul>
      {!results.length && <p className="muted">{loading ? vi.common.loading : vi.models.noModels}</p>}
      {results.length > 0 && (
        <footer className="catalog-pagination">
          <span>{start + 1}–{Math.min(start + PAGE_SIZE, results.length)} / {results.length}</span>
          <button
            type="button"
            className="ghost icon-button"
            aria-label={vi.models.prevPage}
            disabled={!current}
            onClick={() => setPage(current - 1)}
          >
            <ChevronLeft size={16} />
          </button>
          {current + 1} / {pages}
          <button
            type="button"
            className="ghost icon-button"
            aria-label={vi.models.nextPage}
            disabled={current + 1 === pages}
            onClick={() => setPage(current + 1)}
          >
            <ChevronRight size={16} />
          </button>
        </footer>
      )}
    </section>
  );
}
