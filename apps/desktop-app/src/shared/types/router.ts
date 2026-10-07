import type { ChartPoint } from "./common";

/** `features/router` domain contract. Backend branches: `desktop/05`, `06`. */

export interface RouterMetrics {
  requests: number | null;
  activeRequests: number | null;
  inputTokens: number | null;
  outputTokens: number | null;
  cacheTokens: number | null;
  totalTokens: number | null;
  costUsd: number | null;
  /** Percent 0..100; null when the denominator is unknown. */
  errorRate: number | null;
  rateLimited: number | null;
  latencyP50Ms: number | null;
  latencyP95Ms: number | null;
  latencyP99Ms: number | null;
  ttftMs: number | null;
  tokensPerSec: number | null;
}

export type RouterSeriesId = "requests" | "tokens" | "cost" | "errors";

export interface RouterSeries {
  id: RouterSeriesId;
  label: string;
  unit: string;
  points: ChartPoint[];
}

export interface ProviderTraffic {
  providerId: string;
  label: string;
  requests: number;
  share: number;
}

export interface ModelTraffic {
  model: string;
  providerId: string;
  requests: number;
  share: number;
}

export interface RouterDashboard {
  metrics: RouterMetrics;
  series: RouterSeries[];
  providerTraffic: ProviderTraffic[];
  modelTraffic: ModelTraffic[];
  generatedAt: number;
}

export type ProviderKind = "openrouter" | "openai" | "anthropic" | "google" | "local" | "custom";
export type ProviderHealth = "healthy" | "degraded" | "offline" | "unknown";

export interface ProviderSummary {
  id: string;
  label: string;
  kind: ProviderKind;
  enabled: boolean;
  health: ProviderHealth;
  modelCount: number;
  requests24h: number;
  cost24hUsd: number | null;
  lastUsedAt: number | null;
}

export interface ProviderModel {
  id: string;
  providerId: string;
  label: string;
  contextWindow: number | null;
  available: boolean;
  requests: number | null;
  tokens: number | null;
  costUsd: number | null;
  latencyP50Ms: number | null;
  errors: number | null;
  lastUsedAt: number | null;
}

export type CredentialState = "healthy" | "rate_limited" | "disabled" | "missing";

export interface CredentialSummary {
  id: string;
  providerId: string;
  alias: string;
  state: CredentialState;
  createdAt: number;
  lastUsedAt: number | null;
  /** Non-secret identifier shown to the operator; never the key material. */
  fingerprint: string;
}

export interface ProviderQuota {
  window: string;
  requestsUsed: number | null;
  requestsLimit: number | null;
  tokensUsed: number | null;
  tokensLimit: number | null;
  resetsAt: number | null;
}

export interface ProviderHealthEntry {
  providerId: string;
  label: string;
  health: ProviderHealth;
  checkedAt: number;
  latencyMs: number | null;
  message: string | null;
}

export interface RouterHealth {
  status: ProviderHealth;
  providers: ProviderHealthEntry[];
  updatedAt: number;
}

export interface ProviderDetail {
  provider: ProviderSummary;
  models: ProviderModel[];
  credentials: CredentialSummary[];
  quota: ProviderQuota | null;
  healthEntry: ProviderHealthEntry | null;
}

export interface ProviderSaveRequest {
  providerId: string;
  label: string;
  kind: ProviderKind;
  endpoint: string;
  enabled: boolean;
}

export type RequestResult = "success" | "error" | "cancelled";

export interface RouterRequestSummary {
  id: string;
  at: number;
  sessionId: string | null;
  agentId: string | null;
  providerId: string;
  model: string;
  credentialAlias: string | null;
  ttftMs: number | null;
  durationMs: number | null;
  inputTokens: number | null;
  outputTokens: number | null;
  cacheTokens: number | null;
  costUsd: number | null;
  retries: number;
  fallback: boolean;
  result: RequestResult;
  errorCode: string | null;
}

export interface RequestAttempt {
  seq: number;
  providerId: string;
  model: string;
  credentialAlias: string | null;
  at: number;
  durationMs: number | null;
  ok: boolean;
  errorCode: string | null;
}

export interface RouterRequestDetail extends RouterRequestSummary {
  requestPreview: string | null;
  responsePreview: string | null;
  attempts: RequestAttempt[];
}

export interface RequestQuery {
  providerId?: string;
  model?: string;
  result?: RequestResult;
  sessionId?: string;
  limit?: number;
}

export interface CredentialSaveRequest {
  providerId: string;
  alias: string;
  secret: string;
}

export interface ProviderByIdQuery {
  providerId: string;
}

export interface RequestByIdQuery {
  requestId: string;
}

export interface DashboardQuery {
  windowHours?: number;
}

export interface ProviderFilterQuery {
  providerId?: string;
}

export interface CredentialByIdQuery {
  providerId: string;
  credentialId: string;
}
