/**
 * Router mock backend: fixtures + handlers for the 14 `router_*` V1 commands.
 *
 * In-memory arrays, mutated by the command handlers, so UI actions (add
 * provider, save/delete credential, probe, remove) are reflected on refetch.
 * List endpoints pass through `scenarioList(...)`; the ticker is idempotent.
 * Owner: desktop/05-router-dashboard + desktop/06-router-provider
 */
import { emitMockEvent, ensureMockTicker, getMockScene, registerMockHandler, scheduleMockEvent, scenarioList } from "../../../shared/ipc/mock";
import { AppError } from "../../../shared/types/common";
import type {
  CredentialByIdQuery,
  CredentialSaveRequest,
  CredentialState,
  CredentialSummary,
  DashboardQuery,
  ModelTraffic,
  ProviderByIdQuery,
  ProviderDetail,
  ProviderFilterQuery,
  ProviderHealth,
  ProviderHealthEntry,
  ProviderKind,
  ProviderModel,
  ProviderQuota,
  ProviderSaveRequest,
  ProviderSummary,
  ProviderTraffic,
  RequestAttempt,
  RequestByIdQuery,
  RequestQuery,
  RouterDashboard,
  RouterHealth,
  RouterMetrics,
  RouterRequestDetail,
  RouterRequestSummary,
  RouterSeries,
} from "../../../shared/types/router";

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;
const DAY_MS = 86_400_000;

// ---------------------------------------------------------------------------
// Fixtures (canon providers from docs/desktop/OWNERSHIP.md section 3)
// ---------------------------------------------------------------------------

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

interface RouterMockState {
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

const PROVIDER_CYCLE = ["openrouter", "openai", "openrouter", "google", "openrouter", "kiraai", "openai", "openrouter", "google", "anthropic"] as const;
const SESSION_POOL = ["sess-a1b2c3", "sess-d4e5f6", "sess-g7h8i9", null] as const;
const AGENT_POOL = ["sub-writer", "sub-storyboard", "sub-asset", "sub-unreal", null] as const;
const ERROR_CODES = ["RATE_LIMITED", "TIMEOUT", "UPSTREAM_5XX", "BAD_REQUEST"] as const;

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

function modelsForSeed(models: ProviderModel[], providerId: string): ProviderModel[] {
  return models.filter((model) => model.providerId === providerId);
}

function credentialAliasFor(providerId: string, index: number): string | null {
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

    const attempt = (seq: number, attemptProviderId: string, attemptModel: string, ok: boolean, durationMs: number, errorCode: string | null): RequestAttempt => ({
      seq,
      providerId: attemptProviderId,
      model: attemptModel,
      credentialAlias: credentialAliasFor(attemptProviderId, index),
      at: at + seq * 400,
      durationMs,
      ok,
      errorCode,
    });

    const attempts: RequestAttempt[] = special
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

let state: RouterMockState = buildState();

// ---------------------------------------------------------------------------
// Handler plumbing
// ---------------------------------------------------------------------------

function register<Q, R>(command: string, handler: (query: Q) => R | Promise<R>): void {
  registerMockHandler(command, async (raw) => handler((raw ?? {}) as Q));
}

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

function toSummary(request: RouterRequestDetail): RouterRequestSummary {
  const { requestPreview: _requestPreview, responsePreview: _responsePreview, attempts: _attempts, ...summary } = request;
  return summary;
}

function notFound(what: string): AppError {
  return new AppError({ code: "NOT_FOUND", message: `${what} does not exist`, retryable: false });
}

function worstHealth(healths: ProviderHealth[]): ProviderHealth {
  if (healths.length === 0) return "unknown";
  if (healths.includes("offline")) return "offline";
  if (healths.includes("degraded")) return "degraded";
  if (healths.every((health) => health === "healthy")) return "healthy";
  return "unknown";
}

function fingerprint(secret: string): string {
  let hash = 0;
  for (let index = 0; index < secret.length; index += 1) {
    hash = (hash * 31 + secret.charCodeAt(index)) >>> 0;
  }
  return hash.toString(16).padStart(8, "0").slice(0, 8);
}

// ---------------------------------------------------------------------------
// Dashboard / traffic
// ---------------------------------------------------------------------------

function buildSeries(now: number): RouterSeries[] {
  const points = (base: number, amplitude: number, phase: number, scale = 1) =>
    Array.from({ length: 24 }, (_, hour) => ({
      t: now - (23 - hour) * HOUR_MS,
      v: Number(Math.max(0, (base + amplitude * Math.sin((hour + phase) / 2.4) + ((hour * 37 + phase * 11) % 23)) * scale).toFixed(scale < 1 ? 2 : 0)),
    }));
  return [
    { id: "requests", label: "Requests", unit: "requests", points: points(120, 45, 1) },
    { id: "tokens", label: "Tokens", unit: "tokens", points: points(180_000, 60_000, 5) },
    { id: "cost", label: "Cost", unit: "usd", points: points(2.6, 1.1, 8, 0.1) },
    { id: "errors", label: "Errors", unit: "errors", points: points(6, 4, 3) },
  ];
}

function buildTraffic(): { providerTraffic: ProviderTraffic[]; modelTraffic: ModelTraffic[] } {
  const cutoff = Date.now() - DAY_MS;
  const byProvider = new Map<string, number>();
  const byModel = new Map<string, { providerId: string; requests: number }>();
  for (const request of state.requests) {
    if (request.at < cutoff) continue;
    byProvider.set(request.providerId, (byProvider.get(request.providerId) ?? 0) + 1);
    const current = byModel.get(request.model);
    if (current) current.requests += 1;
    else byModel.set(request.model, { providerId: request.providerId, requests: 1 });
  }
  const providerTotal = [...byProvider.values()].reduce((total, value) => total + value, 0) || 1;
  const modelTotal = [...byModel.values()].reduce((total, value) => total + value.requests, 0) || 1;
  const providerTraffic: ProviderTraffic[] = [...byProvider.entries()]
    .map(([providerId, requests]) => ({
      providerId,
      label: state.providers.find((provider) => provider.id === providerId)?.label ?? providerId,
      requests,
      share: Number(((requests / providerTotal) * 100).toFixed(1)),
    }))
    .sort((a, b) => b.requests - a.requests);
  const modelTraffic: ModelTraffic[] = [...byModel.entries()]
    .map(([model, entry]) => ({ model, providerId: entry.providerId, requests: entry.requests, share: Number(((entry.requests / modelTotal) * 100).toFixed(1)) }))
    .sort((a, b) => b.requests - a.requests);
  return { providerTraffic, modelTraffic };
}

const EMPTY_METRICS: RouterMetrics = {
  requests: null,
  activeRequests: null,
  inputTokens: null,
  outputTokens: null,
  cacheTokens: null,
  totalTokens: null,
  costUsd: null,
  errorRate: null,
  rateLimited: null,
  latencyP50Ms: null,
  latencyP95Ms: null,
  latencyP99Ms: null,
  ttftMs: null,
  tokensPerSec: null,
};

// ---------------------------------------------------------------------------
// Live ticker: request started → completed/failed, usage updated
// ---------------------------------------------------------------------------

function startTicker(): void {
  ensureMockTicker("router-traffic", 4000, () => {
    if (getMockScene().mode !== "live") return;
    const tick = state.tick + 1;
    state.tick = tick;
    const providerId = PROVIDER_CYCLE[(tick - 1) % PROVIDER_CYCLE.length] ?? "openrouter";
    const providerModels = modelsForSeed(state.models, providerId);
    const model = providerModels[tick % Math.max(1, providerModels.length)] ?? providerModels[0];
    const result = tick % 17 === 0 ? "error" : tick % 23 === 0 ? "cancelled" : "success";
    const inputTokens = 700 + ((tick * 113) % 4200);
    const outputTokens = 120 + ((tick * 71) % 1500);
    const request: RouterRequestSummary = {
      id: `req-live-${String(tick).padStart(4, "0")}`,
      at: Date.now(),
      sessionId: SESSION_POOL[tick % SESSION_POOL.length] ?? null,
      agentId: AGENT_POOL[tick % AGENT_POOL.length] ?? null,
      providerId,
      model: model?.id ?? "unknown",
      credentialAlias: credentialAliasFor(providerId, tick),
      ttftMs: 240 + ((tick * 41) % 800),
      durationMs: result === "cancelled" ? 30_000 : 800 + ((tick * 191) % 5200),
      inputTokens,
      outputTokens,
      cacheTokens: tick % 3 === 0 ? 300 + ((tick * 29) % 700) : null,
      costUsd: Number((inputTokens * 3e-6 + outputTokens * 1.5e-5).toFixed(5)),
      retries: tick % 9 === 0 ? 1 : 0,
      fallback: tick % 9 === 0,
      result,
      errorCode: result === "error" ? ERROR_CODES[tick % ERROR_CODES.length] ?? "UPSTREAM_5XX" : null,
    };

    state.requests.unshift({
      ...request,
      requestPreview: `POST /v1/chat/completions\nmodel: ${request.model}\nmessages:\n  user: live traffic tick ${tick}`,
      responsePreview: result === "success" ? `{"id":"${request.id}","choices":[{"message":{"role":"assistant","content":"ok"}}]}` : null,
      attempts: [
        {
          seq: 1,
          providerId,
          model: request.model,
          credentialAlias: request.credentialAlias,
          at: request.at,
          durationMs: request.durationMs,
          ok: result === "success",
          errorCode: request.errorCode,
        },
      ],
    });
    if (state.requests.length > 250) state.requests.length = 250;

    state.totalCount += 1;
    if (result === "error") state.errorCount += 1;
    const metrics = state.metrics;
    metrics.requests = (metrics.requests ?? 0) + 1;
    metrics.activeRequests = 1 + (tick % 3);
    metrics.inputTokens = (metrics.inputTokens ?? 0) + inputTokens;
    metrics.outputTokens = (metrics.outputTokens ?? 0) + outputTokens;
    metrics.totalTokens = (metrics.inputTokens ?? 0) + (metrics.outputTokens ?? 0);
    metrics.costUsd = Number(((metrics.costUsd ?? 0) + (request.costUsd ?? 0)).toFixed(4));
    metrics.errorRate = Number(((state.errorCount / state.totalCount) * 100).toFixed(1));
    if (request.errorCode === "RATE_LIMITED") metrics.rateLimited = (metrics.rateLimited ?? 0) + 1;

    emitMockEvent("router.request.started", { request });
    scheduleMockEvent(900, result === "success" ? "router.request.completed" : "router.request.failed", { request });
    emitMockEvent("router.usage.updated", { metrics: { ...metrics } });
  });
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

export function registerRouterMocks(): void {
  state = buildState();

  register<undefined, ProviderSummary[]>("router_providers_list", () => scenarioList(state.providers.map((provider) => ({ ...provider }))));

  register<{ query?: DashboardQuery }, RouterDashboard>("router_dashboard_get", () => {
    const now = Date.now();
    if (sceneIsEmpty()) {
      return { metrics: { ...EMPTY_METRICS }, series: [], providerTraffic: [], modelTraffic: [], generatedAt: now };
    }
    return { metrics: { ...state.metrics }, series: buildSeries(now), ...buildTraffic(), generatedAt: now };
  });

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

  register<{ query?: RequestQuery }, RouterRequestSummary[]>("router_requests_list", ({ query }) => {
    const filters = query ?? {};
    const rows = state.requests
      .filter(
        (request) =>
          (!filters.providerId || request.providerId === filters.providerId) &&
          (!filters.result || request.result === filters.result) &&
          (!filters.sessionId || request.sessionId === filters.sessionId) &&
          (!filters.model || request.model.toLowerCase().includes(filters.model.toLowerCase())),
      )
      .sort((a, b) => b.at - a.at)
      .map(toSummary);
    return scenarioList(filters.limit != null ? rows.slice(0, filters.limit) : rows);
  });

  register<{ query: RequestByIdQuery }, RouterRequestDetail>("router_request_get", ({ query }) => {
    const request = state.requests.find((candidate) => candidate.id === query.requestId);
    if (!request) throw notFound(`request \`${query.requestId}\``);
    return { ...request, attempts: request.attempts.map((attempt) => ({ ...attempt })) };
  });

  register<undefined, RouterHealth>("router_health_get", () => {
    const providers = scenarioList(state.health.map((entry) => ({ ...entry })));
    return { status: worstHealth(providers.map((entry) => entry.health)), providers, updatedAt: Date.now() };
  });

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

  startTicker();
}

function sceneIsEmpty(): boolean {
  return getMockScene().mode === "empty";
}
