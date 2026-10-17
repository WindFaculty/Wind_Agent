/**
 * Router provider-side mock handlers (branch `desktop/06-router-provider`).
 *
 * The real backend for these 10 commands landed in branch 06, so this module is
 * not registered from `app/bootstrap/mocks.ts`: at runtime the commands fall
 * through to Tauri IPC. Tests register it through `mocks/test-only.ts` so the
 * React pages keep rendering canon fixtures. Branch 05's telemetry handlers
 * live in `mocks/dashboard.ts` and are test-only for the same reason.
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
import { notFound, register, state } from "./fixtures";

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

function fingerprint(secret: string): string {
  let hash = 0;
  for (let index = 0; index < secret.length; index += 1) {
    hash = (hash * 31 + secret.charCodeAt(index)) >>> 0;
  }
  return hash.toString(16).padStart(8, "0").slice(0, 8);
}

/**
 * Mirrors the Rust `protocol_for_kind`: `google` parses in the production
 * schema but its wire path is not implemented, so the real save rejects it.
 */
function assertMappableKind(kind: string): void {
  if (kind === "google") {
    throw new AppError({ code: "INVALID", message: "protocol \"google\" is a catalog identity only; its wire path is not implemented", retryable: false });
  }
}

export function registerRouterProviderMocks(): void {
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
    assertMappableKind(query.kind);
    if (query.kind !== "openrouter" && !query.endpoint.trim()) {
      throw new AppError({ code: "INVALID", message: `kind \`${query.kind}\` needs an explicit endpoint`, retryable: false });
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
    if (state.providers.length <= 1) {
      throw new AppError({ code: "INVALID", message: "cannot remove the only provider: the router requires at least one provider instance", retryable: false });
    }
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
      entry.message = "TCP connect succeeded; this is not an API round trip and says nothing about the key";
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
    const duplicate = state.credentials.some((credential) => credential.id === query.alias && credential.providerId !== query.providerId);
    if (duplicate) {
      throw new AppError({ code: "INVALID", message: `credential id \`${query.alias}\` is already used by another provider`, retryable: false });
    }
    const summary: CredentialSummary = {
      id: query.alias,
      providerId: query.providerId,
      alias: query.alias,
      state: "healthy",
      createdAt: Date.now(),
      lastUsedAt: null,
      fingerprint: `fp_${fingerprint(query.secret)}`,
    };
    const existing = state.credentials.findIndex((credential) => credential.id === query.alias && credential.providerId === query.providerId);
    if (existing >= 0) state.credentials[existing] = summary;
    else state.credentials.push(summary);
    return { ...summary };
  });

  register<{ query: CredentialByIdQuery }, { deleted: boolean }>("router_credential_delete", ({ query }) => {
    const index = state.credentials.findIndex((credential) => credential.id === query.credentialId && credential.providerId === query.providerId);
    if (index < 0) return { deleted: false };
    state.credentials.splice(index, 1);
    return { deleted: true };
  });
}
