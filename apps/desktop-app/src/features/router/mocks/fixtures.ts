/**
 * Router mock fixtures: the in-memory provider/model/credential/request state
 * shared by the branch-05 dashboard handlers (`mocks/dashboard.ts`) and the
 * branch-06 provider handlers (`mocks/providers.ts`).
 *
 * Fixtures are canon (`docs/desktop/OWNERSHIP.md` section 3). List endpoints
 * pass through `scenarioList(...)`; the traffic ticker is idempotent.
 */
import { registerMockHandler } from "../../../shared/ipc/mock";
import { AppError } from "../../../shared/types/common";
import type {
  CredentialState,
  CredentialSummary,
  ProviderHealth,
  ProviderHealthEntry,
  ProviderKind,
  ProviderModel,
  ProviderQuota,
  ProviderSummary,
  RouterMetrics,
  RouterRequestDetail,
  RouterRequestSummary,
} from "../../../shared/types/router";

export const MINUTE_MS = 60_000;
export const HOUR_MS = 3_600_000;
export const DAY_MS = 86_400_000;

interface ModelSeed {
  id: string;
  label: string;
  contextWindow: number | null;
  available: boolean;
  share: number;
  /** Explicit unknown overrides for the honesty tests. */
  latencyP50Ms?: number | null;
  costUsd?: number | null;
}

interface CredentialSeed {
  id: string;
  alias: string;
  state: CredentialState;
  fingerprint: string;
  ageMs: number;
  usedAgoMs: number | null;
}

interface ProviderSeed {
  id: string;
  label: string;
  kind: ProviderKind;
  health: ProviderHealth;
  requests24h: number;
  cost24hUsd: number | null;
  lastUsedAgoMs: number | null;
  quota: ProviderQuota | null;
  healthMessage: string | null;
  healthLatencyMs: number | null;
  models: ModelSeed[];
  credentials: CredentialSeed[];
}

function providerSeeds(): ProviderSeed[] {
  const now = Date.now();
  return [
    {
      id: "openrouter",
      label: "OpenRouter",
      kind: "openrouter",
      health: "healthy",
      requests24h: 18234,
      cost24hUsd: 42.18,
      lastUsedAgoMs: 2 * MINUTE_MS,
      quota: {
        window: "24h",
        requestsUsed: 18234,
        requestsLimit: 25_000,
        tokensUsed: 9_412_000,
        tokensLimit: 20_000_000,
        resetsAt: now + 6 * HOUR_MS,
      },
      healthMessage: null,
      healthLatencyMs: 142,
      models: [
        { id: "anthropic/claude-sonnet-4.5", label: "Claude Sonnet 4.5", contextWindow: 200_000, available: true, share: 0.5 },
        { id: "deepseek/deepseek-v3.2", label: "DeepSeek V3.2", contextWindow: 128_000, available: true, share: 0.3 },
        { id: "openai/gpt-5.1", label: "GPT-5.1", contextWindow: 400_000, available: true, share: 0.2 },
      ],
      credentials: [
        { id: "cred-or-main", alias: "cred-or-main", state: "healthy", fingerprint: "fp_9c41d2e8", ageMs: 32 * DAY_MS, usedAgoMs: 5 * MINUTE_MS },
        { id: "cred-or-backup", alias: "cred-or-backup", state: "rate_limited", fingerprint: "fp_1a77b0c4", ageMs: 9 * DAY_MS, usedAgoMs: 2 * HOUR_MS },
      ],
    },
    {
      id: "kiraai",
      label: "KiraAI",
      kind: "custom",
      health: "healthy",
      requests24h: 2210,
      cost24hUsd: null,
      lastUsedAgoMs: 18 * MINUTE_MS,
      quota: null,
      healthMessage: null,
      healthLatencyMs: 510,
      models: [{ id: "kira-2-pro", label: "Kira 2 Pro", contextWindow: 256_000, available: true, share: 1, latencyP50Ms: null }],
      credentials: [
        { id: "cred-kira-main", alias: "cred-kira-main", state: "healthy", fingerprint: "fp_44b1f0a9", ageMs: 12 * DAY_MS, usedAgoMs: 18 * MINUTE_MS },
      ],
    },
    {
      id: "openai",
      label: "OpenAI",
      kind: "openai",
      health: "healthy",
      requests24h: 4977,
      cost24hUsd: 18.4,
      lastUsedAgoMs: 7 * MINUTE_MS,
      quota: null,
      healthMessage: null,
      healthLatencyMs: 233,
      models: [
        { id: "gpt-5.1", label: "GPT-5.1", contextWindow: 400_000, available: true, share: 0.5 },
        { id: "gpt-5.1-mini", label: "GPT-5.1 mini", contextWindow: 400_000, available: true, share: 0.3 },
        { id: "o4", label: "o4", contextWindow: 200_000, available: true, share: 0.2, costUsd: null },
      ],
      credentials: [
        { id: "cred-oa-main", alias: "cred-oa-main", state: "healthy", fingerprint: "fp_77d0e512", ageMs: 21 * DAY_MS, usedAgoMs: 7 * MINUTE_MS },
      ],
    },
    {
      id: "anthropic",
      label: "Anthropic",
      kind: "anthropic",
      health: "degraded",
      requests24h: 812,
      cost24hUsd: 9.75,
      lastUsedAgoMs: 1 * HOUR_MS,
      quota: null,
      healthMessage: "No healthy credential — requests fail over to OpenRouter.",
      healthLatencyMs: 1240,
      models: [
        { id: "claude-sonnet-4.5", label: "Claude Sonnet 4.5", contextWindow: 200_000, available: true, share: 0.7 },
        { id: "claude-opus-4.1", label: "Claude Opus 4.1", contextWindow: 200_000, available: false, share: 0.3 },
      ],
      credentials: [],
    },
    {
      id: "google",
      label: "Google",
      kind: "google",
      health: "healthy",
      requests24h: 1503,
      cost24hUsd: 6.2,
      lastUsedAgoMs: 33 * MINUTE_MS,
      quota: null,
      healthMessage: null,
      healthLatencyMs: 318,
      models: [
        { id: "gemini-3-pro", label: "Gemini 3 Pro", contextWindow: 1_000_000, available: true, share: 0.6 },
        { id: "gemini-3-flash", label: "Gemini 3 Flash", contextWindow: 1_000_000, available: true, share: 0.4, costUsd: null },
      ],
      credentials: [
        { id: "cred-g-main", alias: "cred-g-main", state: "healthy", fingerprint: "fp_2f88ac31", ageMs: 17 * DAY_MS, usedAgoMs: 33 * MINUTE_MS },
      ],
    },
  ];
}

export interface RouterMockState {
  providers: ProviderSummary[];
  models: ProviderModel[];
  credentials: CredentialSummary[];
  quotas: Map<string, ProviderQuota | null>;
  health: ProviderHealthEntry[];
  requests: RouterRequestDetail[];
  selectedProviderId: string | null;
  endpoints: Map<string, string>;
  metrics: RouterMetrics;
  tick: number;
  totalCount: number;
  errorCount: number;
}

export const PROVIDER_CYCLE = ["openrouter", "openai", "openrouter", "google", "openrouter", "kiraai", "openai", "openrouter", "google", "anthropic"] as const;
export const SESSION_POOL = ["sess-a1b2c3", "sess-d4e5f6", "sess-g7h8i9", null] as const;
export const AGENT_POOL = ["sub-writer", "sub-storyboard", "sub-asset", "sub-unreal", null] as const;
export const ERROR_CODES = ["RATE_LIMITED", "TIMEOUT", "UPSTREAM_5XX", "BAD_REQUEST"] as const;

function buildState(): RouterMockState {
  const now = Date.now();
  const providers: ProviderSummary[] = [];
  const models: ProviderModel[] = [];
  const credentials: CredentialSummary[] = [];
  const quotas = new Map<string, ProviderQuota | null>();
  const health: ProviderHealthEntry[] = [];
  const endpoints = new Map<string, string>();

  providerSeeds().forEach((seed, providerIndex) => {
    providers.push({
      id: seed.id,
      label: seed.label,
      kind: seed.kind,
      enabled: true,
      health: seed.health,
      modelCount: seed.models.length,
      requests24h: seed.requests24h,
      cost24hUsd: seed.cost24hUsd,
      lastUsedAt: seed.lastUsedAgoMs == null ? null : now - seed.lastUsedAgoMs,
    });
    quotas.set(seed.id, seed.quota);
    endpoints.set(seed.id, `https://api.${seed.id}.example/v1`);
    health.push({
      providerId: seed.id,
      label: seed.label,
      health: seed.health,
      checkedAt: now - (30 + providerIndex * 45) * 1000,
      latencyMs: seed.healthLatencyMs,
      message: seed.healthMessage,
    });

    const shareTotal = seed.models.reduce((sum, model) => sum + model.share, 0) || 1;
    seed.models.forEach((model, modelIndex) => {
      const share = model.share / shareTotal;
      const requests = seed.requests24h > 0 ? Math.round(seed.requests24h * share) : null;
      const tokens = requests == null ? null : Math.round(requests * (420 + modelIndex * 180));
      const cost =
        model.costUsd !== undefined
          ? model.costUsd
          : seed.cost24hUsd == null || requests == null
            ? null
            : Number((seed.cost24hUsd * share).toFixed(4));
      const latency = model.latencyP50Ms !== undefined ? model.latencyP50Ms : 820 + providerIndex * 160 + modelIndex * 120;
      const errors = requests == null ? null : Math.round(requests * ((providerIndex + modelIndex) % 4 === 0 ? 0.021 : 0.004));
      models.push({
        id: model.id,
        providerId: seed.id,
        label: model.label,
        contextWindow: model.contextWindow,
        available: model.available,
        requests,
        tokens,
        costUsd: cost,
        latencyP50Ms: latency,
        errors,
        lastUsedAt: seed.lastUsedAgoMs == null ? null : now - seed.lastUsedAgoMs - modelIndex * 3 * MINUTE_MS,
      });
    });

    seed.credentials.forEach((credential) => {
      credentials.push({
        id: credential.id,
        providerId: seed.id,
        alias: credential.alias,
        state: credential.state,
        createdAt: now - credential.ageMs,
        lastUsedAt: credential.usedAgoMs == null ? null : now - credential.usedAgoMs,
        fingerprint: credential.fingerprint,
      });
    });
  });

  const requests = buildRequests(now, models);
  const errorCount = requests.filter((request) => request.result === "error").length;

  return {
    providers,
    models,
    credentials,
    quotas,
    health,
    requests,
    selectedProviderId: "openrouter",
    endpoints,
    metrics: {
      requests: requests.length,
      activeRequests: 2,
      inputTokens: sum(requests, (request) => request.inputTokens),
      outputTokens: sum(requests, (request) => request.outputTokens),
      cacheTokens: null,
      totalTokens: sum(requests, (request) => request.inputTokens) + sum(requests, (request) => request.outputTokens),
      costUsd: Number(sum(requests, (request) => request.costUsd).toFixed(4)),
      errorRate: Number(((errorCount / requests.length) * 100).toFixed(1)),
      rateLimited: requests.filter((request) => request.errorCode === "RATE_LIMITED").length,
      latencyP50Ms: 1042,
      latencyP95Ms: 3810,
      latencyP99Ms: 6900,
      ttftMs: 612,
      tokensPerSec: null,
    },
    tick: 0,
    totalCount: requests.length,
    errorCount,
  };
}

function sum(requests: RouterRequestDetail[], pick: (request: RouterRequestDetail) => number | null): number {
  return requests.reduce((total, request) => total + (pick(request) ?? 0), 0);
}

export function modelsForSeed(models: ProviderModel[], providerId: string): ProviderModel[] {
  return models.filter((model) => model.providerId === providerId);
}

export function credentialAliasFor(providerId: string, index: number): string | null {
  if (providerId === "openrouter") return index % 4 === 0 ? "cred-or-backup" : "cred-or-main";
  if (providerId === "openai") return "cred-oa-main";
  if (providerId === "google") return "cred-g-main";
  if (providerId === "kiraai") return "cred-kira-main";
  return null;
}

function buildRequests(now: number, models: ProviderModel[]): RouterRequestDetail[] {
  const requests: RouterRequestDetail[] = [];

  for (let index = 0; index < 40; index += 1) {
    const providerId = PROVIDER_CYCLE[index % PROVIDER_CYCLE.length] ?? "openrouter";
    const providerModels = modelsForSeed(models, providerId);
    const model = providerModels[index % providerModels.length] ?? providerModels[0];
    const sessionId = SESSION_POOL[index % SESSION_POOL.length] ?? null;
    const agentId = AGENT_POOL[index % AGENT_POOL.length] ?? null;

    const special = index === 0;
    const result = special ? "success" : index % 7 === 3 ? "error" : index % 13 === 5 ? "cancelled" : "success";
    const retries = special ? 2 : result === "cancelled" ? 0 : index % 5 === 0 ? 1 + (index % 2) : 0;
    const fallback = special || (retries > 0 && index % 10 === 0);
    const inputTokens = 800 + ((index * 137) % 5200);
    const outputTokens = 150 + ((index * 89) % 1800);
    const cacheTokens = index % 3 === 0 ? 400 + ((index * 31) % 900) : null;
    const costUsd = Number((inputTokens * 3e-6 + outputTokens * 1.5e-5).toFixed(5));
    const at = special ? now - 2 * MINUTE_MS : now - (index + 1) * (DAY_MS / 42);

    const attempt = (seq: number, attemptProviderId: string, attemptModel: string, ok: boolean, durationMs: number, errorCode: string | null) => ({
      seq,
      providerId: attemptProviderId,
      model: attemptModel,
      credentialAlias: credentialAliasFor(attemptProviderId, index),
      at: at + seq * 400,
      durationMs,
      ok,
      errorCode,
    });

    const attempts = special
      ? [
          attempt(1, "anthropic", "claude-sonnet-4.5", false, 118, "NO_CREDENTIAL"),
          attempt(2, "openai", "gpt-5.1", false, 940, "RATE_LIMITED"),
          attempt(3, "openrouter", "anthropic/claude-sonnet-4.5", true, 2140, null),
        ]
      : [attempt(1, providerId, model?.id ?? "unknown", result === "success", 900 + ((index * 211) % 7000), result === "error" ? ERROR_CODES[index % ERROR_CODES.length] ?? "UPSTREAM_5XX" : null)];

    const summary: RouterRequestSummary = {
      id: `req-${String(index + 1).padStart(4, "0")}`,
      at,
      sessionId,
      agentId,
      providerId,
      model: special ? "anthropic/claude-sonnet-4.5" : model?.id ?? "unknown",
      credentialAlias: special ? "cred-or-backup" : credentialAliasFor(providerId, index),
      ttftMs: result === "success" ? 280 + ((index * 53) % 900) : null,
      durationMs: result === "cancelled" ? 40_000 + index : 900 + ((index * 211) % 7000),
      inputTokens,
      outputTokens,
      cacheTokens,
      costUsd: result === "success" ? costUsd : result === "error" ? Number((costUsd * 0.2).toFixed(5)) : null,
      retries,
      fallback,
      result,
      errorCode: result === "error" ? ERROR_CODES[index % ERROR_CODES.length] ?? "UPSTREAM_5XX" : null,
    };

    requests.push({
      ...summary,
      requestPreview: `POST /v1/chat/completions\nmodel: ${summary.model}\ncredential: ${summary.credentialAlias ?? "(none)"}\nmessages:\n  system: You are a WindAgent subagent.\n  user: Continue "${sessionId ?? "unbound"}": summarize the last tool result and propose the next step.`,
      responsePreview:
        result === "success"
          ? `{"id":"${summary.id}","model":"${summary.model}","choices":[{"index":0,"message":{"role":"assistant","content":"The last tool result shows the pipeline advanced. Next step: render shot 042 take 3."}}],"usage":{"prompt_tokens":${inputTokens},"completion_tokens":${outputTokens}}}`
          : null,
      attempts,
    });
  }

  return requests;
}

// ---------------------------------------------------------------------------
// Live state
// ---------------------------------------------------------------------------

export let state: RouterMockState = buildState();

export function resetRouterMockState(): void {
  state = buildState();
}

// ---------------------------------------------------------------------------
// Shared handler plumbing
// ---------------------------------------------------------------------------

export function register<Q, R>(command: string, handler: (query: Q) => R | Promise<R>): void {
  registerMockHandler(command, async (raw) => handler((raw ?? {}) as Q));
}

export function notFound(what: string): AppError {
  return new AppError({ code: "NOT_FOUND", message: `${what} does not exist`, retryable: false });
}
