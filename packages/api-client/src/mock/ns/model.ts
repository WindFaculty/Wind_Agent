/**
 * Model catalogue, providers, keys, the local runtime and the automatic model.
 * Enabled flags and health stay in `store.providers` because turns and the
 * overview read them; everything else lives here. Changes go out on topic
 * `model`.
 */
import type {
  AuthKind,
  AutoModel,
  CredentialStatus,
  Health,
  LocalModelStatus,
  Model,
  ModelPrice,
  ModelTier,
  Protocol,
  Provider,
  ProviderQuota,
  ProviderTestResult,
  RateLimit,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers, MockHost } from "../server";
import type { Store } from "../state";
import { recordProbeCall } from "./usage";

interface ProviderRecord {
  provider_id: string;
  name: string;
  protocol: Protocol;
  protocols: Protocol[];
  base_url: string;
  auth: AuthKind;
  builtin: boolean;
  latency_ms?: number;
  credential_saved: boolean;
  quota?: ProviderQuota;
  revision: number;
  health: Health;
}

interface ModelState {
  providers: Map<string, ProviderRecord>;
  models: Map<string, Model>;
  auto: AutoModel;
  local: LocalModelStatus;
  /** Key of the search-only backend, which has no provider entry. */
  exaHasKey: boolean;
}

const states = new WeakMap<Store, ModelState>();

/** Signs in with a ChatGPT account; its models exist only while signed in. */
const CODEX = "openai-codex";

const keyOf = (providerId: string, modelId: string): string => `${providerId}/${modelId}`;

function defaultAuto(): AutoModel {
  return {
    revision: 1,
    enabled: true,
    mode: "tiers",
    tiers: {
      light: [
        { provider_id: "nvidia", model_id: "deepseek-v4" },
        { provider_id: "anthropic", model_id: "claude-haiku-5-5" },
      ],
      standard: [
        { provider_id: "anthropic", model_id: "claude-sonnet-5-6" },
        { provider_id: "nvidia", model_id: "glm-5.3" },
        { provider_id: "openrouter", model_id: "muse-ember-1.1" },
      ],
      strong: [
        { provider_id: "anthropic", model_id: "claude-opus-5-6" },
        { provider_id: "openai", model_id: "gpt-6.3-astra" },
      ],
      fallback: [{ provider_id: "nvidia", model_id: "glm-5.3" }],
    },
    rules: [
      {
        enabled: true,
        when: { kind: "task_kind", task_kind: "code" },
        model_ref: { provider_id: "anthropic", model_id: "claude-opus-5-6" },
      },
      {
        enabled: true,
        when: { kind: "caller", caller: "assistant" },
        model_ref: { provider_id: "gemini", model_id: "gemini-4-hydrogen" },
      },
      {
        enabled: true,
        when: { kind: "contains", text: "bảo mật" },
        model_ref: { provider_id: "openai", model_id: "gpt-6.3-astra" },
      },
      {
        enabled: true,
        when: { kind: "tokens_over", tokens: 100_000 },
        model_ref: { provider_id: "anthropic", model_id: "claude-sonnet-5-6" },
      },
      {
        enabled: false,
        when: { kind: "task_kind", task_kind: "research" },
        model_ref: { provider_id: "nvidia", model_id: "glm-5.3" },
      },
    ],
    otherwise: { kind: "tiers" },
    classifier: { backend: "ollama", model: "tev1:4b" },
    deadline_ms: 400,
  };
}

function fallbackProvider(providerId: string): ProviderRecord {
  return {
    provider_id: providerId,
    name: providerId,
    protocol: "openai_chat",
    protocols: ["openai_chat"],
    base_url: "http://127.0.0.1:9",
    auth: "bearer",
    builtin: true,
    credential_saved: true,
    revision: 1,
    health: { state: "healthy" },
  };
}

function stateOf(store: Store): ModelState {
  let state = states.get(store);
  if (!state) {
    const providers = new Map<string, ProviderRecord>();
    for (const providerId of store.providers.keys()) providers.set(providerId, fallbackProvider(providerId));
    state = {
      providers,
      models: new Map(),
      auto: defaultAuto(),
      local: { running: false, loaded: [] },
      exaHasKey: false,
    };
    states.set(store, state);
  }
  return state;
}

/** Whether the catalogue holds this provider model. */
export function modelExists(store: Store, ref: { provider_id: string; model_id: string }): boolean {
  return stateOf(store).models.has(keyOf(ref.provider_id, ref.model_id));
}

export function providerIsHealthy(provider: Provider): boolean {
  const hasKey = provider.auth === "none" || provider.credential_saved;
  return (
    hasKey && provider.health.state !== "open" && provider.health.state !== "degraded"
  );
}

export function providersOf(store: Store): Provider[] {
  const state = stateOf(store);
  return [...state.providers.values()].map((record) => providerView(store, record));
}

function providerView(store: Store, record: ProviderRecord): Provider {
  const base = store.providers.get(record.provider_id);
  const healthy = base?.healthy ?? true;
  const health: Health = healthy
    ? record.health
    : record.health.state === "healthy"
      ? { state: "open", reason: "Provider vừa báo lỗi ở lượt gần nhất." }
      : record.health;
  return {
    provider_id: record.provider_id,
    name: record.name,
    protocol: record.protocol,
    protocols: record.protocols,
    base_url: record.base_url,
    auth: record.auth,
    builtin: record.builtin,
    enabled: base?.enabled ?? true,
    health,
    ...(record.latency_ms !== undefined && { latency_ms: record.latency_ms }),
    credential_saved: record.auth === "none" ? true : record.credential_saved,
    ...(record.quota !== undefined && { quota: record.quota }),
    revision: record.revision,
  };
}

function modelsOfProvider(state: ModelState, providerId: string): Model[] {
  return [...state.models.values()].filter((model) => model.provider_id === providerId);
}

function publishModel(host: MockHost, model: Model): void {
  host.bus.publish("model", { type: "model.updated", data: model });
}

function publishProvider(host: MockHost, record: ProviderRecord): void {
  host.bus.publish("model", { type: "provider.updated", data: providerView(host.store, record) });
}

function credentialView(record: ProviderRecord): CredentialStatus {
  return {
    provider_id: record.provider_id,
    has_key: record.auth === "none" ? true : record.credential_saved,
  };
}

function requireRevision(record: { revision: number }, expected: number | undefined, what: string): void {
  if (expected !== undefined && expected !== record.revision) {
    fail("conflict", `${what} đã thay đổi. Mở lại rồi thử tiếp.`, {
      current_revision: record.revision,
    });
  }
}

function provider(host: MockHost, providerId: string): ProviderRecord {
  const record = stateOf(host.store).providers.get(providerId);
  if (!record) fail("not_found", "Không tìm thấy provider.", { provider_id: providerId });
  return record;
}

function nextMidnight(now: number): number {
  const date = new Date(now);
  return Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate() + 1);
}

export function seedModels(store: Store): void {
  const now = store.now();
  const state: ModelState = {
    providers: new Map(),
    models: new Map(),
    auto: defaultAuto(),
    local: {
      running: true,
      version: "0.9.2",
      gpu: {
        name: "NVIDIA GeForce RTX 4070",
        vram_total_mib: 12_288,
        vram_used_mib: 4_096,
      },
      loaded: [{ model: "tev1:4b", size_vram_mib: 4_096, until_ms: now + 300_000 }],
    },
    exaHasKey: false,
  };
  const addProvider = (
    fields: Omit<ProviderRecord, "revision" | "health" | "credential_saved"> & {
      credential_saved?: boolean;
    },
  ): void => {
    const { credential_saved = true, ...rest } = fields;
    state.providers.set(fields.provider_id, {
      ...rest,
      credential_saved: fields.auth === "none" ? true : credential_saved,
      revision: 1,
      health: { state: "healthy" },
    });
    store.providers.set(fields.provider_id, {
      provider_id: fields.provider_id,
      enabled: true,
      healthy: true,
    });
  };
  const dayReset = nextMidnight(now);
  addProvider({
    provider_id: "anthropic",
    name: "Anthropic",
    protocol: "anthropic_messages",
    protocols: ["anthropic_messages"],
    base_url: "https://api.anthropic.com",
    auth: "x_api_key",
    builtin: true,
    latency_ms: 820,
    quota: { used_ratio: 0.62, window: "week", resets_ms: dayReset + 4 * 86_400_000 },
  });
  addProvider({
    provider_id: "openai",
    name: "OpenAI",
    protocol: "openai_responses",
    protocols: ["openai_responses", "openai_chat"],
    base_url: "https://api.openai.com/v1",
    auth: "bearer",
    builtin: true,
    latency_ms: 940,
    quota: { used_ratio: 0.41, window: "week", resets_ms: dayReset + 5 * 86_400_000 },
  });
  addProvider({
    provider_id: CODEX,
    name: "OpenAI Codex",
    protocol: "openai_responses",
    protocols: ["openai_responses"],
    base_url: "https://chatgpt.com/backend-api/codex",
    auth: "account",
    builtin: true,
    credential_saved: false,
  });
  addProvider({
    provider_id: "openrouter",
    name: "OpenRouter",
    protocol: "openai_chat",
    protocols: ["openai_chat", "openai_responses"],
    base_url: "https://openrouter.ai/api/v1",
    auth: "bearer",
    builtin: true,
    latency_ms: 2_310,
    quota: { used_ratio: 0.93, window: "day", resets_ms: dayReset },
  });
  addProvider({
    provider_id: "nvidia",
    name: "NVIDIA",
    protocol: "openai_chat",
    protocols: ["openai_chat"],
    base_url: "https://integrate.api.nvidia.com/v1",
    auth: "bearer",
    builtin: true,
    latency_ms: 1_180,
    quota: { used_ratio: 0.18, window: "day", resets_ms: dayReset },
  });
  addProvider({
    provider_id: "gemini",
    name: "Gemini",
    protocol: "gemini_generate_content",
    protocols: ["gemini_generate_content", "gemini_live", "gemini_decisions"],
    base_url: "https://generativelanguage.googleapis.com",
    auth: "x_goog_api_key",
    builtin: true,
    latency_ms: 610,
    quota: { used_ratio: 0.27, window: "day", resets_ms: dayReset },
  });
  addProvider({
    provider_id: "ollama",
    name: "Ollama (trên máy)",
    protocol: "ollama",
    protocols: ["ollama"],
    base_url: "http://127.0.0.1:11434",
    auth: "none",
    builtin: true,
  });

  const price = (input: string, output: string): ModelPrice => ({
    input_usd_per_mtok: input,
    output_usd_per_mtok: output,
  });
  const addModel = (
    provider_id: string,
    model_id: string,
    display_name: string,
    tier: ModelTier,
    fields: Partial<Omit<Model, "provider_id" | "model_id" | "display_name" | "tier">> & {
      protocol?: Protocol;
    } = {},
  ): void => {
    const model: Model = {
      provider_id,
      model_id,
      display_name,
      protocol: fields.protocol ?? "openai_chat",
      supports_tools: fields.supports_tools ?? true,
      supports_reasoning: fields.supports_reasoning ?? true,
      free: fields.free ?? false,
      local: fields.local ?? false,
      enabled: fields.enabled ?? true,
      tier,
      ...(fields.context_window !== undefined && { context_window: fields.context_window }),
      ...(fields.max_output_tokens !== undefined && { max_output_tokens: fields.max_output_tokens }),
      ...(fields.price !== undefined && { price: fields.price }),
      ...(fields.health !== undefined && { health: fields.health }),
      ...(fields.vram_mib !== undefined && { vram_mib: fields.vram_mib }),
      ...(fields.rate_limit !== undefined && { rate_limit: fields.rate_limit }),
    };
    state.models.set(keyOf(provider_id, model_id), model);
  };
  addModel("anthropic", "claude-opus-5-6", "Claude Opus 5.6", "strong", {
    protocol: "anthropic_messages",
    context_window: 200_000,
    price: price("15.00", "75.00"),
  });
  addModel("anthropic", "claude-sonnet-5-6", "Claude Sonnet 5.6", "standard", {
    protocol: "anthropic_messages",
    context_window: 200_000,
    price: price("3.00", "15.00"),
  });
  addModel("anthropic", "claude-haiku-5-5", "Claude Haiku 5.5", "light", {
    protocol: "anthropic_messages",
    context_window: 200_000,
    enabled: false,
    price: price("0.80", "4.00"),
  });
  addModel("openai", "gpt-6.3-astra", "GPT-6.3 Astra", "strong", {
    protocol: "openai_responses",
    context_window: 400_000,
    price: price("10.00", "30.00"),
  });
  addModel("openrouter", "claude-sonnet", "Claude Sonnet (OpenRouter)", "standard", {
    context_window: 200_000,
    price: price("3.00", "15.00"),
    rate_limit: openrouterLimit(now),
  });
  addModel("openrouter", "muse-ember-1.1", "Muse Ember 1.1", "standard", {
    context_window: 131_072,
    free: true,
  });
  addModel("nvidia", "glm-5.3", "GLM-5.3", "standard", { context_window: 131_072, free: true });
  addModel("nvidia", "deepseek-v4", "DeepSeek V4.1 Flash", "light", {
    context_window: 131_072,
    free: true,
    supports_reasoning: false,
  });
  addModel("gemini", "gemini-4-neon", "Gemini 4 Neon", "strong", {
    protocol: "gemini_generate_content",
    context_window: 1_000_000,
    price: price("1.25", "10.00"),
  });
  addModel("gemini", "gemini-4-hydrogen", "Gemini 4 Hydrogen", "standard", {
    protocol: "gemini_generate_content",
    context_window: 1_000_000,
    price: price("0.30", "2.50"),
  });
  addModel("gemini", "gemini-4-live", "Gemini 4 Live", "voice", {
    protocol: "gemini_live",
    context_window: 128_000,
    supports_tools: false,
  });
  addModel("ollama", "tev1:4b", "tev1:4b", "light", {
    protocol: "ollama",
    context_window: 32_768,
    free: true,
    local: true,
    enabled: false,
    supports_reasoning: false,
    vram_mib: 4_096,
  });
  states.set(store, state);
}

function openrouterLimit(now: number): RateLimit {
  return {
    rpm_used: 12,
    rpm_limit: 60,
    tpm_used: 48_000,
    tpm_limit: 200_000,
    rpd_used: 140,
    rpd_limit: 150,
    tpd_used: 1_200_000,
    tpd_limit: 2_000_000,
    rpd_reset_ms: nextMidnight(now),
    daily_exhausted: false,
    tier: "Free",
    source: "observed",
  };
}

function latencyFor(providerId: string): number {
  let sum = 0;
  for (const char of providerId) sum += char.charCodeAt(0);
  return 350 + (sum % 900);
}

export const modelHandlers = {
  "model.list": (params, { host }) => {
    const state = stateOf(host.store);
    const items = [...state.models.values()].filter(
      (model) => params.provider_id === undefined || model.provider_id === params.provider_id,
    );
    return { items, watermark: host.bus.watermark("model") };
  },
  "model.refresh": (params, { host }) => {
    const state = stateOf(host.store);
    if (params.provider_id !== undefined) provider(host, params.provider_id);
    const job_id = host.jobs.start("model.refresh", "Làm mới danh mục model", () => {
      const targets =
        params.provider_id !== undefined
          ? [params.provider_id]
          : [...state.providers.keys()];
      let count = 0;
      for (const providerId of targets) {
        const record = state.providers.get(providerId);
        if (record && record.health.state !== "healthy") record.health = { state: "healthy" };
        for (const model of modelsOfProvider(state, providerId)) {
          count++;
          let changed = false;
          if (model.health !== undefined && model.health.state !== "healthy") {
            model.health = { state: "healthy" };
            changed = true;
          }
          if (model.rate_limit !== undefined) {
            delete model.rate_limit;
            changed = true;
          }
          if (changed) publishModel(host, model);
        }
      }
      return { models: count };
    });
    return { job_id };
  },
  "model.enabled.set": ({ provider_id, models }, { host }) => {
    const state = stateOf(host.store);
    provider(host, provider_id);
    if (models.length === 0) invalid("models", "Cần ít nhất một model để đổi.");
    for (const change of models) {
      const model = state.models.get(keyOf(provider_id, change.model_id));
      if (!model) {
        fail("not_found", `Không tìm thấy model ${change.model_id} trong provider.`, {
          provider_id,
          state: change.model_id,
        });
      }
      model.enabled = change.enabled;
      publishModel(host, model);
    }
    return {
      items: modelsOfProvider(state, provider_id),
      watermark: host.bus.watermark("model"),
    };
  },
  "model.auto.get": (_, { host }) => stateOf(host.store).auto,
  "model.auto.set": (params, { host }) => {
    const state = stateOf(host.store);
    requireRevision(state.auto, params.expected_revision, "Cấu hình auto model");
    if (params.deadline_ms < 1) invalid("deadline_ms", "deadline_ms phải lớn hơn 0.");
    const next: AutoModel = {
      revision: state.auto.revision + 1,
      enabled: params.enabled,
      mode: params.mode,
      tiers: params.tiers,
      rules: params.rules,
      otherwise: params.otherwise,
      ...(params.classifier !== undefined && { classifier: params.classifier }),
      deadline_ms: params.deadline_ms,
    };
    state.auto = next;
    host.bus.publish("model", { type: "auto_model.updated", data: next });
    return next;
  },
  "provider.list": (_, { host }) => ({
    items: providersOf(host.store),
    watermark: host.bus.watermark("model"),
  }),
  "provider.upsert": (params, { host }) => {
    const state = stateOf(host.store);
    if (!/^[a-z0-9][a-z0-9_.-]*$/.test(params.provider_id)) {
      invalid("provider_id", "Mã provider chỉ gồm chữ thường, số, dấu chấm, gạch ngang.");
    }
    if (!params.name.trim()) invalid("name", "Tên provider không được để trống.");
    if (params.auth === "account") {
      invalid("auth", "Chỉ provider có sẵn mới đăng nhập bằng tài khoản.");
    }
    if (!/^https?:\/\//.test(params.base_url.trim())) {
      invalid("base_url", "Địa chỉ gốc phải bắt đầu bằng http:// hoặc https://.");
    }
    const protocols = [
      params.protocol,
      ...(params.protocols ?? []).filter((entry) => entry !== params.protocol),
    ];
    const existing = state.providers.get(params.provider_id);
    if (existing) {
      requireRevision(existing, params.expected_revision, "Provider");
      existing.name = params.name.trim();
      existing.protocol = params.protocol;
      existing.protocols = protocols;
      existing.base_url = params.base_url.trim();
      existing.auth = params.auth;
      existing.revision += 1;
      publishProvider(host, existing);
      return providerView(host.store, existing);
    }
    const record: ProviderRecord = {
      provider_id: params.provider_id,
      name: params.name.trim(),
      protocol: params.protocol,
      protocols,
      base_url: params.base_url.trim(),
      auth: params.auth,
      builtin: false,
      credential_saved: false,
      revision: 1,
      health: { state: "healthy" },
    };
    state.providers.set(record.provider_id, record);
    host.store.providers.set(record.provider_id, {
      provider_id: record.provider_id,
      enabled: true,
      healthy: true,
    });
    publishProvider(host, record);
    return providerView(host.store, record);
  },
  "provider.remove": ({ provider_id, expected_revision }, { host }) => {
    const state = stateOf(host.store);
    const record = provider(host, provider_id);
    if (record.builtin) {
      fail("invalid_state", "Provider có sẵn không xoá được, chỉ tắt đi.", { state: "builtin" });
    }
    requireRevision(record, expected_revision, "Provider");
    for (const model of modelsOfProvider(state, provider_id)) {
      state.models.delete(keyOf(provider_id, model.model_id));
      host.bus.publish("model", {
        type: "model.removed",
        data: { provider_id, model_id: model.model_id },
      });
    }
    state.providers.delete(provider_id);
    host.store.providers.delete(provider_id);
    host.bus.publish("model", { type: "provider.removed", data: { provider_id } });
    return {};
  },
  "provider.enabled.set": ({ provider_id, enabled, expected_revision }, { host }) => {
    const record = provider(host, provider_id);
    requireRevision(record, expected_revision, "Provider");
    const base = host.store.providers.get(provider_id);
    if (base) base.enabled = enabled;
    record.revision += 1;
    publishProvider(host, record);
    return providerView(host.store, record);
  },
  "provider.test": ({ provider_id }, { host }): ProviderTestResult => {
    const record = provider(host, provider_id);
    const base = host.store.providers.get(provider_id);
    const ok = base?.healthy ?? true;
    const latency_ms = latencyFor(provider_id);
    record.latency_ms = latency_ms;
    record.health = ok
      ? { state: "healthy" }
      : { state: "open", reason: "Provider chưa kết nối được. Kiểm tra khóa hoặc mạng." };
    publishProvider(host, record);
    recordProbeCall(
      host.store,
      provider_id,
      ok,
      latency_ms,
      ok ? undefined : "Provider chưa kết nối được. Kiểm tra khóa hoặc mạng.",
    );
    return {
      ok,
      latency_ms,
      codex_limits: [],
      ...(ok
        ? {}
        : {
            error: "Provider chưa kết nối được. Kiểm tra khóa hoặc mạng.",
            error_code: "server" as const,
          }),
    };
  },
  "credential.status": (_, { host }) => {
    const state = stateOf(host.store);
    const items: CredentialStatus[] = [...state.providers.values()].map((record) =>
      credentialView(record),
    );
    items.push({ provider_id: "exa", has_key: state.exaHasKey });
    return { items, watermark: host.bus.watermark("model") };
  },
  "credential.prompt": ({ provider_id }, { host }) => {
    if (provider_id === "exa") {
      stateOf(host.store).exaHasKey = true;
      host.bus.publish("model", {
        type: "credential.changed",
        data: { provider_id, has_key: true },
      });
      return { stored: true };
    }
    const record = provider(host, provider_id);
    if (record.auth === "none") invalid("provider_id", "Provider này không cần khóa.");
    // Bản giả lập không mở hộp thoại hệ điều hành: coi như người dùng đã nhập khóa hợp lệ.
    record.credential_saved = true;
    if (provider_id === CODEX) {
      const model: Model = {
        provider_id,
        model_id: "gpt-6.3-astra",
        display_name: "GPT-6.3 Astra (Codex)",
        protocol: "openai_responses",
        context_window: 400_000,
        supports_tools: true,
        supports_reasoning: true,
        free: false,
        local: false,
        enabled: true,
      };
      stateOf(host.store).models.set(keyOf(provider_id, model.model_id), model);
      publishModel(host, model);
    }
    host.bus.publish("model", {
      type: "credential.changed",
      data: credentialView(record),
    });
    publishProvider(host, record);
    return { stored: true };
  },
  "credential.delete": ({ provider_id }, { host }) => {
    if (provider_id === "exa") {
      stateOf(host.store).exaHasKey = false;
      const status: CredentialStatus = { provider_id, has_key: false };
      host.bus.publish("model", { type: "credential.changed", data: status });
      return status;
    }
    const record = provider(host, provider_id);
    if (record.auth === "none") invalid("provider_id", "Provider này không cần khóa.");
    record.credential_saved = false;
    if (provider_id === CODEX) {
      const state = stateOf(host.store);
      for (const { model_id } of modelsOfProvider(state, provider_id)) {
        state.models.delete(keyOf(provider_id, model_id));
        host.bus.publish("model", { type: "model.removed", data: { provider_id, model_id } });
      }
    }
    const status = credentialView(record);
    host.bus.publish("model", { type: "credential.changed", data: status });
    publishProvider(host, record);
    return status;
  },
  "model.local.status": (_, { host }) => stateOf(host.store).local,
  "model.local.pull": ({ model: rawName }, { host }) => {
    const name = rawName.trim();
    if (!name) invalid("model", "Tên model không được để trống.");
    const state = stateOf(host.store);
    const job_id = host.jobs.start("model.local.pull", `Tải model ${name}`, () => {
      const key = keyOf("ollama", name);
      let entry = state.models.get(key);
      if (!entry) {
        entry = {
          provider_id: "ollama",
          model_id: name,
          display_name: name,
          protocol: "ollama",
          supports_tools: true,
          supports_reasoning: false,
          free: true,
          local: true,
          enabled: true,
          tier: "light",
          vram_mib: 4_096,
        };
        state.models.set(key, entry);
      }
      publishModel(host, entry);
      const loaded = state.local.loaded.filter((item) => item.model !== name);
      loaded.push({
        model: name,
        size_vram_mib: entry.vram_mib ?? 4_096,
        until_ms: host.store.now() + 300_000,
      });
      state.local.loaded = loaded;
      if (state.local.gpu) {
        state.local.gpu.vram_used_mib = Math.min(
          state.local.gpu.vram_total_mib,
          loaded.reduce((sum, item) => sum + item.size_vram_mib, 0),
        );
      }
      return {};
    });
    return { job_id };
  },
} satisfies Handlers;
