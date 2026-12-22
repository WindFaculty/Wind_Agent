import { ChartColumn, SlidersHorizontal } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type {
  CredentialStatus,
  HealthState,
  ModelCatalogEntry,
  OllamaStatusResult,
  ProviderInfo,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore, useDisabledKeys } from "../../state/catalogStore";
import { modelRefKey } from "./autoModel";
import { ModelCatalog } from "./ModelCatalog";
import { useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { AutoModelPanel } from "./AutoModelPanel";
import { GatewayDiagnosticsPanel } from "./GatewayDiagnosticsPanel";
import { OllamaPanel } from "./OllamaPanel";
import { ProviderDashboardPanel } from "./ProviderDashboardPanel";
import { ProvidersPanel } from "./ProvidersPanel";
import { UsageView } from "./UsageView";
import { isSearchProvider } from "./providers";

export function ModelsView({ page }: { page: "models" | "providers" }) {
  const isProviderPage = page === "providers";
  const title = isProviderPage ? vi.models.providerTitle : vi.models.title;
  const disabled = useDisabledKeys();
  const catalogRevision = useHostStore((state) => state.catalogRevision);
  const credentialRevision = useHostStore((state) => state.credentialRevision);
  const setCatalog = useCatalogStore((state) => state.setModels);
  const [tab, setTab] = useState<"config" | "usage">("config");
  const [providers, setProviders] = useState<ProviderInfo[]>([]);
  const [credentials, setCredentials] = useState<CredentialStatus[]>([]);
  const [models, setModels] = useState<ModelCatalogEntry[]>([]);
  const [ollama, setOllama] = useState<OllamaStatusResult | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [selectedProviderId, setSelectedProviderId] = useState<string | null>(null);
  const [probeHealth, setProbeHealth] = useState<Record<string, HealthState>>({});

  const updateProbeHealth = useCallback((id: string, health: HealthState | null) => {
    setProbeHealth((current) => {
      if (health === null) {
        if (!(id in current)) return current;
        const { [id]: _removed, ...rest } = current;
        return rest;
      }
      return { ...current, [id]: health };
    });
  }, []);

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
    <section key={page} className="page models-view" aria-label={title} data-testid={page + "-view"}>
      <header className="page-header">
        <div>
          <h1>{title}</h1>
          <p className="muted">
            {loading && !providers.length
              ? vi.common.loading
              : isProviderPage
                ? vi.models.summary(providers.filter(({ id }) => !isSearchProvider(id)).length, models.length)
                : vi.models.enabledCount(models.filter(m => !disabled.has(modelRefKey(m))).length, models.length)}
          </p>
        </div>
        {!isProviderPage && <div className="segmented" role="group" aria-label={title}>
          <button
            type="button"
            className={`ghost small${tab === "config" ? " is-active" : ""}`}
            data-testid="config-tab"
            aria-pressed={tab === "config"}
            onClick={() => setTab("config")}
          >
            <SlidersHorizontal size={15} aria-hidden="true" />{vi.models.providersTab}
          </button>
          <button
            type="button"
            className={`ghost small${tab === "usage" ? " is-active" : ""}`}
            data-testid="usage-tab"
            aria-pressed={tab === "usage"}
            onClick={() => setTab("usage")}
          >
            <ChartColumn size={15} aria-hidden="true" />{vi.models.usageTab}
          </button>
        </div>}
      </header>

      {error ? <p className="error-text">{error}</p> : null}
      {!isProviderPage && tab === "usage" ? (
        <UsageView providers={providers} />
      ) : null}
      <div className={`model-configuration ${page}-layout`} hidden={!isProviderPage && tab === "usage"}>
        {isProviderPage ? <>
          <div className="providers-column" data-testid="providers-left-column">
            <ProvidersPanel
              providers={providers}
              credentials={credentials}
              models={models}
              loading={loading}
              onReload={load}
              selectedProviderId={selectedProviderId}
              onSelectProvider={setSelectedProviderId}
              probeHealth={probeHealth}
              onProbeHealth={updateProbeHealth}
            />
            <OllamaPanel
              status={ollama}
              models={models}
              loading={loading}
              onReload={load}
            />
            <GatewayDiagnosticsPanel />
          </div>
          <ProviderDashboardPanel
            providers={providers}
            credentials={credentials}
            models={models}
            selectedProviderId={selectedProviderId}
            onSelectProvider={setSelectedProviderId}
            probeHealth={probeHealth}
          />
        </> : <>
          <ModelCatalog models={models} providers={providers} loading={loading} reload={load} />
          <AutoModelPanel />
        </>}
      </div>
    </section>
  );
}
