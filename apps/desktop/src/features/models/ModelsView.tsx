import { useCallback, useEffect, useState } from "react";
import type {
  CredentialStatus,
  ModelCatalogEntry,
  OllamaStatusResult,
  ProviderInfo,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { AutoModelPanel } from "./AutoModelPanel";
import { OllamaPanel } from "./OllamaPanel";
import { ProvidersPanel } from "./ProvidersPanel";
import { UsageView } from "./UsageView";

export function ModelsView() {
  const catalogRevision = useHostStore((state) => state.catalogRevision);
  const credentialRevision = useHostStore((state) => state.credentialRevision);
  const setCatalog = useCatalogStore((state) => state.setModels);
  const [tab, setTab] = useState<"providers" | "usage">("providers");
  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [credentials, setCredentials] = useState<CredentialStatus[]>([]);
  const [models, setModels] = useState<ModelCatalogEntry[]>([]);
  const [ollama, setOllama] = useState<OllamaStatusResult | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [providersResult, credentialsResult, modelsResult, ollamaResult] =
        await Promise.all([
          activeHost().call("providers/list", {}),
          activeHost().call("credentials/status", {}),
          activeHost().call("models/list", {}),
          activeHost().call("ollama/status", {}),
        ]);
      setProviders(providersResult.providers);
      setCredentials(credentialsResult);
      setModels(modelsResult.models);
      setOllama(ollamaResult);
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

  return (
    <section className="page models-view" aria-label={vi.models.ariaLabel} data-testid="models-view">
      <header className="page-header">
        <div>
          <h1>{vi.models.title}</h1>
          <p className="muted">{vi.models.hint}</p>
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
      {loading && providers.length === 0 ? (
        <p className="muted">{vi.common.loading}</p>
      ) : null}

      {tab === "usage" ? (
        <UsageView providers={providers} />
      ) : (
        <>
          <ProvidersPanel
            providers={providers}
            credentials={credentials}
            models={models}
            onReload={load}
          />
          <OllamaPanel
            status={ollama}
            models={models}
            loading={loading}
            onReload={load}
          />
          <AutoModelPanel />
        </>
      )}
    </section>
  );
}
