import type {
  AuthKind,
  CredentialStatus,
  HealthState,
  ModelCatalogEntry,
  Protocol,
  ProviderInfo,
  ProvidersTestResult,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export interface ProviderFormValues {
  id: string;
  name: string;
  protocol: Protocol;
  protocols?: Protocol[];
  base_url: string;
  auth: AuthKind;
}

export type ProviderFormErrors = Partial<Record<keyof ProviderFormValues, string>>;

export const PROVIDER_ID_PATTERN = /^[a-z0-9._-]{1,64}$/;

export const ALL_PROTOCOLS: readonly Protocol[] = [
  "openai_chat",
  "openai_responses",
  "anthropic_messages",
  "gemini_generate_content",
  "gemini_live",
  "gemini_decisions",
  "ollama",
];
const AUTH_KINDS: readonly AuthKind[] = ["bearer", "x-api-key", "x-goog-api-key", "none"];

/** Keeps the primary protocol first and deduplicates all enabled protocols. */
export function normalizeProtocols(
  primary: Protocol,
  protocols?: readonly Protocol[],
): Protocol[] {
  const list: Protocol[] = [primary];
  for (const protocol of protocols ?? []) {
    if (!list.includes(protocol)) list.push(protocol);
  }
  return list;
}

function isLoopback(hostname: string): boolean {
  const host = hostname.replace(/^\[|\]$/g, "").toLowerCase();
  return host === "localhost" || host === "127.0.0.1" || host === "::1";
}

export function isAllowedBaseUrl(value: string): boolean {
  let url: URL;
  try {
    url = new URL(value.trim());
  } catch {
    return false;
  }
  if (url.protocol === "https:" || url.protocol === "wss:") return true;
  return (url.protocol === "http:" || url.protocol === "ws:") && isLoopback(url.hostname);
}

/** Returns field error *keys* so the component can render localized text. */
export function validateProviderForm(values: ProviderFormValues): ProviderFormErrors {
  const errors: ProviderFormErrors = {};
  if (!PROVIDER_ID_PATTERN.test(values.id)) errors.id = "formInvalidId";
  if (values.name.trim().length === 0) errors.name = "formInvalidName";
  if (
    !ALL_PROTOCOLS.includes(values.protocol) ||
    (values.protocols !== undefined &&
      values.protocols.some((protocol) => !ALL_PROTOCOLS.includes(protocol)))
  ) {
    errors.protocol = "formInvalidProtocol";
  }
  if (!isAllowedBaseUrl(values.base_url)) errors.base_url = "formInvalidUrl";
  if (!AUTH_KINDS.includes(values.auth)) errors.auth = "formInvalidProtocol";
  return errors;
}

/** Search-only backends live outside the AI provider catalogue; Gemini is now a full AI provider too. */
export const SEARCH_PROVIDER_IDS = ["exa"] as const;
export type SearchProviderId = (typeof SEARCH_PROVIDER_IDS)[number];

export function isSearchProvider(id: string): boolean {
  return (SEARCH_PROVIDER_IDS as readonly string[]).includes(id);
}

export interface ProviderRow {
  id: string;
  name: string;
  protocol: Protocol;
  protocols: Protocol[];
  baseUrl: string;
  auth: AuthKind;
  builtin: boolean;
  hasKey: boolean;
  /** Local providers such as Ollama use auth "none" and never need a key. */
  noAuth: boolean;
  modelCount: number;
  health: HealthState;
}

export function formatProviderHost(baseUrl: string): string | null {
  try {
    return new URL(baseUrl).host || null;
  } catch {
    return null;
  }
}

export function effectiveProviderHealth(
  modelHealth: HealthState,
  probeHealth: HealthState | undefined,
): HealthState {
  if (modelHealth === "open") return "open";
  if (probeHealth !== undefined) return probeHealth;
  return modelHealth;
}

const HEALTH_RANK: Record<HealthState, number> = {
  unknown: 0,
  healthy: 1,
  degraded: 2,
  open: 3,
};

/** Worst health among a provider's models; providers without models are unknown. */
export function providerHealth(models: readonly ModelCatalogEntry[]): HealthState {
  let worst: HealthState = "unknown";
  for (const model of models) {
    const state = model.health?.state ?? "unknown";
    if (HEALTH_RANK[state] > HEALTH_RANK[worst]) worst = state;
  }
  return worst;
}

export function providerRows(
  providers: readonly ProviderInfo[],
  credentials: readonly CredentialStatus[],
  models: readonly ModelCatalogEntry[],
  probeHealth?: Readonly<Record<string, HealthState>>,
): ProviderRow[] {
  const keys = new Map(credentials.map((entry) => [entry.provider_id, entry.has_key]));
  return providers.map((provider) => {
    const owned = models.filter((model) => model.provider_id === provider.id);
    return {
      id: provider.id,
      name: provider.name,
      protocol: provider.protocol,
      protocols: normalizeProtocols(provider.protocol, provider.protocols),
      baseUrl: provider.base_url,
      auth: provider.auth,
      builtin: provider.builtin,
      hasKey: keys.get(provider.id) ?? false,
      noAuth: provider.auth === "none",
      modelCount: owned.length,
      health: effectiveProviderHealth(providerHealth(owned), probeHealth?.[provider.id]),
    };
  });
}

const TEST_ERROR_LABELS: Record<string, string> = {
  auth: vi.models.testErrors.auth,
  rate_limited: vi.models.testErrors.rate_limited,
  network: vi.models.testErrors.network,
  timeout: vi.models.testErrors.timeout,
  server: vi.models.testErrors.server,
  unexpected: vi.models.testErrors.unexpected,
};

export function providerTestErrorLabel(code: string | undefined): string {
  return (code === undefined ? undefined : TEST_ERROR_LABELS[code]) ?? vi.models.testErrors.unexpected;
}

export function providerTestText(result: ProvidersTestResult): string {
  if (result.ok) {
    return result.latency_ms === undefined
      ? vi.models.testOkNoLatency
      : vi.models.testOk(Number(result.latency_ms));
  }
  return providerTestErrorLabel(result.error_code);
}

export function credentialErrorLabel(code: string | undefined): string | null {
  if (code === "doubled_paste") return vi.models.credentialDoubled;
  if (code === "bad_format") return vi.models.credentialBadFormat;
  return null;
}
