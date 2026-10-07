/**
 * Router dashboard mock backend (branch `desktop/05-router-dashboard`):
 * `router_dashboard_get`, `router_requests_list`, `router_request_get`,
 * `router_health_get` plus the traffic ticker.
 *
 * Registered from `app/bootstrap/mocks.ts` until branch 05 wires its real
 * backend. Branch 06's provider-side handlers live in `mocks/providers.ts` and
 * are test-only — see `mocks/test-only.ts`.
 */
import { emitMockEvent, ensureMockTicker, getMockScene, scheduleMockEvent, scenarioList } from "../../../shared/ipc/mock";
import type {
  DashboardQuery,
  ModelTraffic,
  ProviderHealth,
  ProviderHealthEntry,
  ProviderTraffic,
  RequestByIdQuery,
  RequestQuery,
  RouterDashboard,
  RouterHealth,
  RouterMetrics,
  RouterRequestDetail,
  RouterRequestSummary,
  RouterSeries,
} from "../../../shared/types/router";
import {
  AGENT_POOL,
  credentialAliasFor,
  DAY_MS,
  ERROR_CODES,
  HOUR_MS,
  modelsForSeed,
  notFound,
  PROVIDER_CYCLE,
  register,
  resetRouterMockState,
  SESSION_POOL,
  state,
} from "./fixtures";

function toSummary(request: RouterRequestDetail): RouterRequestSummary {
  const { requestPreview: _requestPreview, responsePreview: _responsePreview, attempts: _attempts, ...summary } = request;
  return summary;
}

function worstHealth(healths: ProviderHealth[]): ProviderHealth {
  if (healths.length === 0) return "unknown";
  if (healths.includes("offline")) return "offline";
  if (healths.includes("degraded")) return "degraded";
  if (healths.every((health) => health === "healthy")) return "healthy";
  return "unknown";
}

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

function sceneIsEmpty(): boolean {
  return getMockScene().mode === "empty";
}

// ---------------------------------------------------------------------------
// Registration (branch 05; removed when the branch wires the real backend)
// ---------------------------------------------------------------------------

export function registerRouterDashboardMocks(): void {
  resetRouterMockState();

  register<{ query?: DashboardQuery }, RouterDashboard>("router_dashboard_get", () => {
    const now = Date.now();
    if (sceneIsEmpty()) {
      return { metrics: { ...EMPTY_METRICS }, series: [], providerTraffic: [], modelTraffic: [], generatedAt: now };
    }
    return { metrics: { ...state.metrics }, series: buildSeries(now), ...buildTraffic(), generatedAt: now };
  });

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
    const providers: ProviderHealthEntry[] = scenarioList(state.health.map((entry) => ({ ...entry })));
    return { status: worstHealth(providers.map((entry) => entry.health)), providers, updatedAt: Date.now() };
  });

  startTicker();
}
