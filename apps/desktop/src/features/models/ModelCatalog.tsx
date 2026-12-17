import { CheckCheck, ChevronLeft, ChevronRight, RefreshCw, Search, X } from "lucide-react";
import { useState } from "react";
import type { ModelCatalogEntry, ProviderInfo } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import { modelRefKey } from "./autoModel";
import { ProviderLogo } from "./ProviderLogo";
import {
  disableAllModels,
  isFree,
  selectFreeModels,
  setModelEnabled,
  useDisabledKeys,
} from "../../state/catalogStore";

const PAGE_SIZE = 12;

type SelectionAction =
  | { kind: "free" }
  | { kind: "none" }
  | { kind: "toggle"; model: ModelCatalogEntry; enabled: boolean };

export function ModelCatalog({ models, providers, reload, loading }: {
  models: ModelCatalogEntry[];
  providers: ProviderInfo[];
  reload: () => void;
  loading: boolean;
}) {
  const disabled = useDisabledKeys();
  const [query, setQuery] = useState("");
  const [provider, setProvider] = useState("");
  const [status, setStatus] = useState("");
  const [page, setPage] = useState(0);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState(false);
  const names = new Map(providers.map(p => [p.id, p.name]));
  const terms = query.trim().toLowerCase().split(/\s+/);
  const results = models.filter(m => {
    if (provider && provider !== m.provider_id) return false;
    if (status && disabled.has(modelRefKey(m)) !== (status === "off")) return false;
    const text = `${m.provider_id}/${m.model_id} ${m.display_name} ${names.get(m.provider_id) ?? ""}`.toLowerCase();
    return terms.every(term => text.includes(term));
  });
  const pages = Math.max(1, Math.ceil(results.length / PAGE_SIZE));
  const current = Math.min(page, pages - 1);
  const start = current * PAGE_SIZE;

  const hasFree = models.some(isFree);
  const hasEnabled = models.some(m => !disabled.has(modelRefKey(m)));

  async function applySelection(action: SelectionAction) {
    setPending(true);
    setError(false);
    try {
      await useSettingsStore.getState().updateFresh(activeHost(), settings => {
        if (action.kind === "toggle") return setModelEnabled(settings, action.model, action.enabled);
        if (action.kind === "none") return disableAllModels(settings, models);
        return selectFreeModels(settings, models);
      });
    } catch {
      setError(true);
    } finally {
      setPending(false);
    }
  }

  return (
    <section className="panel model-catalog" data-testid="model-catalog">
      <div className="panel-heading">
        <h2>{vi.models.catalog}</h2>
        <button className="ghost icon-button" aria-label={vi.models.refresh} disabled={loading} onClick={reload}>
          <RefreshCw size={15} />
        </button>
      </div>
      <div className="catalog-actions">
        <div className="catalog-bulk-buttons">
          <button
            type="button"
            className="ghost small catalog-bulk-free"
            disabled={loading || pending || !hasFree}
            data-testid="select-all-free"
            onClick={() => void applySelection({ kind: "free" })}
          >
            <CheckCheck size={15} aria-hidden="true" />
            <span>{vi.models.selectFree}</span>
          </button>
          <button
            type="button"
            className="ghost small catalog-bulk-clear"
            disabled={loading || pending || !hasEnabled}
            data-testid="deselect-all-models"
            onClick={() => void applySelection({ kind: "none" })}
          >
            <X size={15} aria-hidden="true" />
            <span>{vi.models.deselectAll}</span>
          </button>
        </div>
        <p className="catalog-free-hint">{vi.models.freeHint}</p>
      </div>
      <div className="catalog-filters">
        <label className="model-search">
          <Search size={15} />
          <input type="search" aria-label={vi.models.search} placeholder={vi.models.searchPlaceholder}
            value={query} onChange={e => { setQuery(e.target.value); setPage(0); }} />
        </label>
        <select aria-label={vi.models.provider} value={provider}
          onChange={e => { setProvider(e.target.value); setPage(0); }}>
          <option value="">{vi.models.allProviders}</option>
          {[...new Set(models.map(m => m.provider_id))].map(id =>
            <option key={id} value={id}>{names.get(id) ?? id}</option>)}
        </select>
        <select aria-label={vi.models.status} value={status}
          onChange={e => { setStatus(e.target.value); setPage(0); }}>
          <option value="">{vi.models.all}</option>
          <option value="on">{vi.models.enabled}</option>
          <option value="off">{vi.models.disabled}</option>
        </select>
      </div>
      {error && <p className="error-text" role="alert">{vi.models.toggleFailed}</p>}
      <ul className="provider-list">
        {results.slice(start, start + PAGE_SIZE).map(model => {
          const key = modelRefKey(model);
          const enabled = !disabled.has(key);
          const name = names.get(model.provider_id) ?? model.provider_id;
          return (
            <li className="catalog-row" key={key} data-enabled={enabled}>
              <ProviderLogo id={model.provider_id} />
              <span className="provider-row-main" title={model.model_id}>
                <strong>{model.display_name}</strong>
                <span className="provider-count">{name}
                  {" · "}{model.local ? vi.chat.modelLocal : model.free ? vi.chat.modelFree
                    : model.price ? vi.models.paid : vi.models.unknownPrice}
                </span>
              </span>
              <input type="checkbox" role="switch" aria-label={vi.models.toggle(name + " / " + model.model_id)}
                checked={enabled} disabled={pending}
                onChange={e => void applySelection({ kind: "toggle", model, enabled: e.target.checked })} />
            </li>
          );
        })}
      </ul>
      {!results.length && <p className="muted">{loading ? vi.common.loading : vi.models.noModels}</p>}
      {results.length > 0 && (
        <footer className="catalog-pagination">
          <span>{start + 1}–{Math.min(start + PAGE_SIZE, results.length)} / {results.length}</span>
          <button className="ghost icon-button" aria-label={vi.models.prevPage} disabled={!current}
            onClick={() => setPage(current - 1)}><ChevronLeft size={16} /></button>
          {current + 1} / {pages}
          <button className="ghost icon-button" aria-label={vi.models.nextPage} disabled={current + 1 === pages}
            onClick={() => setPage(current + 1)}><ChevronRight size={16} /></button>
        </footer>
      )}
    </section>
  );
}
