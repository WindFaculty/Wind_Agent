import { Monitor, RefreshCw } from "lucide-react";
import { useState } from "react";
import type { ModelCatalogEntry, OllamaStatusResult } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import {
  expiresText,
  formatMib,
  pullPercent,
  vramFit,
  vramFitLabel,
  vramText,
  vramUsedPercent,
} from "./ollama";

export function OllamaPanel({
  status,
  models,
  loading,
  onReload,
}: {
  status: OllamaStatusResult | null;
  models: ModelCatalogEntry[];
  loading: boolean;
  onReload: () => void;
}) {
  const progress = useHostStore((state) => state.ollamaPull);
  const [name, setName] = useState("");
  const [pulling, setPulling] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const localModels = models.filter((model) => model.local === true);
  const percent = pullPercent(progress);

  async function pull() {
    const model = name.trim();
    if (model.length === 0) return;
    setPulling(true);
    setError(null);
    try {
      await activeHost().call("ollama/pull", { model });
      setName("");
      await onReload();
    } catch {
      setError(vi.models.ollama.pullFailed);
    } finally {
      setPulling(false);
    }
  }

  return (
    <section className="panel ollama-panel" data-testid="ollama-section">
      <div className="panel-heading">
        <h2><Monitor size={17} aria-hidden="true" />{vi.models.ollama.title}</h2>
        {status && !status.running && <span className="ollama-offline">{vi.models.ollama.offline}</span>}
        <button
          type="button"
          className="ghost icon-button"
          data-testid="ollama-refresh"
          aria-label={vi.models.ollama.refresh}
          title={vi.models.ollama.refresh}
          onClick={() => void onReload()}
        >
          <RefreshCw size={14} aria-hidden="true" />
        </button>
      </div>
      {loading && !status ? <p className="muted">{vi.common.loading}</p> : null}
      {status && !status.running ? (
        <p className="ollama-off" data-testid="ollama-status" data-running="false">
          {vi.models.ollama.notRunning}
        </p>
      ) : null}
      {status?.running ? (
        <>
          <p className="muted" data-testid="ollama-status" data-running="true">
            {status.version
              ? vi.models.ollama.version(status.version)
              : vi.models.ollama.unknownVram}
          </p>
          {status.gpu ? (
            <div className="ollama-gpu" data-testid="ollama-gpu">
              <div className="ollama-gpu-head">
                <strong>{status.gpu.name}</strong>
                <span className="muted">{vramText(status.gpu)}</span>
              </div>
              <span className="usage-bar" data-testid="ollama-vram-bar">
                <span style={{ width: `${vramUsedPercent(status.gpu) ?? 0}%` }} />
              </span>
            </div>
          ) : null}
          <h3>{vi.models.ollama.loaded}</h3>
          {status.loaded.length === 0 ? (
            <p className="muted">{vi.models.ollama.noLoaded}</p>
          ) : (
            <ul className="ollama-loaded" data-testid="ollama-loaded">
              {status.loaded.map((loaded) => (
                <li key={loaded.model} data-model={loaded.model}>
                  <code>{loaded.model}</code>
                  <span>{formatMib(loaded.size_vram_mib)}</span>
                  <span className="muted" data-testid="ollama-loaded-expiry">
                    {expiresText(loaded) ?? vi.models.ollama.unknownVram}
                  </span>
                </li>
              ))}
            </ul>
          )}
          <form
            className="ollama-pull"
            onSubmit={(event) => {
              event.preventDefault();
              void pull();
            }}
          >
            <input
              value={name}
              placeholder={vi.models.ollama.pullPlaceholder}
              aria-label={vi.models.ollama.pullPlaceholder}
              data-testid="ollama-pull-input"
              onChange={(event) => setName(event.target.value)}
            />
            <button
              type="submit"
              className="primary"
              data-testid="ollama-pull"
              disabled={pulling || name.trim().length === 0}
            >
              {pulling ? vi.models.ollama.pulling : vi.models.ollama.pull}
            </button>
          </form>
          {progress && (pulling || progress.status !== "success") && percent !== null ? (
            <div className="ollama-pull-progress" data-testid="ollama-pull-progress">
              <span className="usage-bar">
                <span style={{ width: `${percent}%` }} />
              </span>
              <span className="muted">
                {vi.models.ollama.pullProgress(progress.model, percent, progress.status)}
              </span>
            </div>
          ) : null}
          {error ? <p className="error-text">{error}</p> : null}
        </>
      ) : null}
      {status?.running ? (
        <>
          <h3>{vi.models.ollama.installed}</h3>
          {localModels.length === 0 ? (
            <p className="muted">{vi.models.ollama.noLocalModels}</p>
          ) : (
            <ul className="ollama-models">
              {localModels.map((model) => {
                const fit = vramFit(model, status.gpu);
                return (
                  <li
                    key={`${model.provider_id}/${model.model_id}`}
                    data-testid="ollama-model"
                    data-model={model.model_id}
                  >
                    <span className="ollama-model-main">
                      <strong>{model.display_name}</strong>
                      <code className="muted">{model.model_id}</code>
                    </span>
                    <span className="muted">{formatMib(model.vram_mib)}</span>
                    <span
                      className={`badge fit-${fit}`}
                      data-testid="ollama-model-fit"
                      data-fit={fit}
                    >
                      {vramFitLabel(fit)}
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      ) : null}
    </section>
  );
}
