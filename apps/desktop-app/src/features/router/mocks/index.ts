/**
 * Router mock backend, `desktop/06-router-provider` half: providers, models,
 * credentials, quota and probe. Registered from `app/bootstrap/mocks.ts`.
 *
 * The telemetry handlers (`router_dashboard_get`, `router_health_get`,
 * `router_requests_list`, `router_request_get`) belong to `desktop/05` and live
 * in `mocks/dashboard.ts`; they are test-only because their Rust commands are
 * real. Owner: desktop/05-router-dashboard + desktop/06-router-provider
 */
import { scenarioList } from "../../../shared/ipc/mock";
import { AppError } from "../../../shared/types/common";
import type {
  CredentialByIdQuery,
  CredentialSaveRequest,
  CredentialSummary,
  ProviderByIdQuery,
  ProviderDetail,
  ProviderFilterQuery,
  ProviderHealthEntry,
  ProviderModel,
  ProviderSaveRequest,
  ProviderSummary,
} from "../../../shared/types/router";
import { fingerprint, notFound, register, resetRouterMockState, state } from "./fixtures";

function detailFor(providerId: string): ProviderDetail | null {
  const provider = state.providers.find((candidate) => candidate.id === providerId);
  if (!provider) return null;
  return {
    provider: { ...provider },
    models: state.models.filter((model) => model.providerId === providerId).map((model) => ({ ...model })),
    credentials: state.credentials.filter((credential) => credential.providerId === providerId).map((credential) => ({ ...credential })),
    quota: state.quotas.get(providerId) ?? null,
    healthEntry: state.health.find((entry) => entry.providerId === providerId) ?? null,
  };
}

export function registerRouterMocks(): void {
  resetRouterMockState();

  register<undefined, ProviderSummary[]>("router_providers_list", () => scenarioList(state.providers.map((provider) => ({ ...provider }))));

  register<{ query: ProviderByIdQuery }, ProviderDetail>("router_provider_get", ({ query }) => {
    const detail = detailFor(query.providerId);
    if (!detail) throw notFound(`provider \`${query.providerId}\``);
    return detail;
  });

  register<{ query?: ProviderFilterQuery }, ProviderModel[]>("router_models_list", ({ query }) =>
    scenarioList(state.models.filter((model) => !query?.providerId || model.providerId === query.providerId).map((model) => ({ ...model }))),
  );

  register<{ query?: ProviderFilterQuery }, CredentialSummary[]>("router_credentials_list", ({ query }) =>
    scenarioList(state.credentials.filter((credential) => !query?.providerId || credential.providerId === query.providerId).map((credential) => ({ ...credential }))),
  );

  register<{ query: ProviderSaveRequest }, ProviderDetail>("router_provider_save", ({ query }) => {
    if (!query.providerId.trim() || !query.label.trim()) {
      throw new AppError({ code: "INVALID", message: "provider id and label are required", retryable: false });
    }
    const existing = state.providers.find((provider) => provider.id === query.providerId);
    if (existing) {
      existing.label = query.label;
      existing.kind = query.kind;
      existing.enabled = query.enabled;
      const entry = state.health.find((candidate) => candidate.providerId === query.providerId);
      if (entry) entry.label = query.label;
    } else {
      state.providers.push({
        id: query.providerId,
        label: query.label,
        kind: query.kind,
        enabled: query.enabled,
        health: "unknown",
        modelCount: 0,
        requests24h: 0,
        cost24hUsd: null,
        lastUsedAt: null,
      });
      state.health.push({
        providerId: query.providerId,
        label: query.label,
        health: "unknown",
        checkedAt: Date.now(),
        latencyMs: null,
        message: "never probed",
      });
      state.quotas.set(query.providerId, null);
    }
    state.endpoints.set(query.providerId, query.endpoint);
    return detailFor(query.providerId) as ProviderDetail;
  });

  register<{ query: ProviderByIdQuery }, { removed: boolean }>("router_provider_remove", ({ query }) => {
    const index = state.providers.findIndex((provider) => provider.id === query.providerId);
    if (index < 0) return { removed: false };
    state.providers.splice(index, 1);
    state.models = state.models.filter((model) => model.providerId !== query.providerId);
    state.credentials = state.credentials.filter((credential) => credential.providerId !== query.providerId);
    state.health = state.health.filter((entry) => entry.providerId !== query.providerId);
    state.quotas.delete(query.providerId);
    state.endpoints.delete(query.providerId);
    state.requests = state.requests.filter((request) => request.providerId !== query.providerId);
    return { removed: true };
  });

  register<{ query: ProviderByIdQuery }, { selected: boolean }>("router_provider_select", ({ query }) => {
    const provider = state.providers.find((candidate) => candidate.id === query.providerId);
    if (!provider) throw notFound(`provider \`${query.providerId}\``);
    state.selectedProviderId = provider.id;
    return { selected: true };
  });

  register<{ query: ProviderByIdQuery }, ProviderHealthEntry>("router_provider_probe", ({ query }) => {
    const entry = state.health.find((candidate) => candidate.providerId === query.providerId);
    const provider = state.providers.find((candidate) => candidate.id === query.providerId);
    if (!entry || !provider) throw notFound(`provider \`${query.providerId}\``);
    const hasCredential = state.credentials.some((credential) => credential.providerId === provider.id && credential.state === "healthy");
    entry.checkedAt = Date.now();
    if (hasCredential || provider.kind === "local") {
      entry.health = "healthy";
      entry.message = null;
      entry.latencyMs = 90 + ((state.tick + provider.id.length * 37) % 420);
    } else {
      entry.health = "degraded";
      entry.message = "No healthy credential is configured for this provider.";
      entry.latencyMs = null;
    }
    provider.health = entry.health;
    return { ...entry };
  });

  register<{ query: CredentialSaveRequest }, CredentialSummary>("router_credential_save", ({ query }) => {
    if (!state.providers.some((provider) => provider.id === query.providerId)) throw notFound(`provider \`${query.providerId}\``);
    if (!query.alias.trim() || !query.secret.trim()) {
      throw new AppError({ code: "INVALID", message: "credential alias and secret are required", retryable: false });
    }
    const summary: CredentialSummary = {
      id: `cred-${query.providerId}-${state.credentials.length + 1}`,
      providerId: query.providerId,
      alias: query.alias,
      state: "healthy",
      createdAt: Date.now(),
      lastUsedAt: null,
      fingerprint: `fp_${fingerprint(query.secret)}`,
    };
    state.credentials.push(summary);
    return { ...summary };
  });

  register<{ query: CredentialByIdQuery }, { deleted: boolean }>("router_credential_delete", ({ query }) => {
    const index = state.credentials.findIndex((credential) => credential.id === query.credentialId && credential.providerId === query.providerId);
    if (index < 0) return { deleted: false };
    state.credentials.splice(index, 1);
    return { deleted: true };
  });
}
