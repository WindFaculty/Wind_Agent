/**
 * Host settings, one object with named sections. `setting.update` replaces
 * only the sections given in the patch and bumps the revision; a stale
 * `expected_revision` is refused with `conflict`.
 */
import type { Setting } from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers } from "../server";
import { DEFAULT_MODEL, FALLBACK_MODEL, type Store } from "../state";

const settings = new WeakMap<Store, Setting>();

function defaultSetting(): Setting {
  return {
    revision: 1,
    agent: {
      default_execution: "host",
      permission: "ask_risky",
      default_model: DEFAULT_MODEL,
      max_steps: 200,
      command_timeout_ms: 120_000,
      deny_path_globs: [".env", "**/*.pem"],
      deny_command_prefixes: ["rm -rf", "git push --force"],
    },
    safety: {
      enabled: true,
      backend: "local",
      model: "nimble:9b-q4_K_M",
      mode: "decision",
      block_threshold: 0.05,
      deadline_ms: 1_500,
      load_timeout_ms: 20_000,
      max_consecutive_blocks: 3,
      api_deadline_ms: 8_000,
    },
    web_search: {
      backends: ["gemini_grounding", "exa", "browser"],
      max_results: 5,
    },
    browser: {
      enabled: true,
      driver_decision: { backend: "ollama", model: "tev1:4b" },
      max_steps: 30,
    },
    sandbox: { mode: "restricted" },
    budget: {
      items: [
        { budget_id: "bdg_day", scope: "total", period: "day", limit_usd: "15.00" },
        {
          budget_id: "bdg_openrouter",
          scope: "provider",
          provider_id: "openrouter",
          period: "month",
          limit_usd: "10.00",
        },
        { budget_id: "bdg_background", scope: "background", period: "day", limit_usd: "5.00" },
      ],
    },
    routing: {
      free_first: true,
      fallback_chain: [FALLBACK_MODEL],
      breaker: { failures: 5, window_ms: 60_000, cooldown_ms: 60_000 },
    },
    git_ai: {
      enabled: true,
      commit_message_template: "{basePrompt}",
      pull_request_template: "{basePrompt}",
    },
    memory: {
      enabled: true,
      idle_after_ms: 60_000,
      upkeep: {
        enabled: false,
        schedule: "0 3 * * *",
        only_when_changed: true,
        max_loss_percent: 25,
      },
    },
    lsp: {
      enabled: true,
      attach_diagnostics: true,
      idle_stop_ms: 300_000,
      max_servers: 2,
      installed: [
        {
          language: "typescript",
          path: "tools/lsp/typescript-language-server",
          version: "4.3.3",
          artifacts: [
            {
              name: "typescript-language-server",
              version: "4.3.3",
              sha256: "9a1f0c4c5d2e8b7a6f3c1e0d9b8a7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b",
            },
          ],
        },
      ],
    },
    checkpoint: {
      enabled: true,
      keep_turns: 50,
      keep_rescues: 20,
      max_untracked_bytes: 2_097_152,
    },
    code_graph: { agent_tool: true },
    context: { profile: "auto" },
    background: {
      enabled: true,
      max_parallel_runs: 6,
      per_run_max_turns: 60,
      per_run_max_tokens: 2_000_000,
      per_run_timeout_ms: 1_800_000,
    },
    notification: { needs_decision: true, failed: true, done: false },
    voice: { voice: "Kore", read_aloud: false },
    tray: { close_to_tray: true, autostart: false },
    orchestration: {
      enabled: true,
      circuit_breaker_failures: 3,
      max_depth: 2,
      max_parallel_workers: 6,
      min_free_disk_gb: 40,
      coordinator_can_approve: true,
      worker_desktop: false,
      external_workers_enabled: true,
    },
    trigger: {
      enabled: false,
      webhook_bind: "127.0.0.1",
      webhook_port: 0,
      webhook_rate_limit_per_min: 60,
      default_poll_interval_secs: 60,
    },
    insight: {
      enabled: true,
      schedule: "0 8-20/4 * * 1-5",
      max_items: 10,
    },
    vm: {
      processors: 2,
      ram_mib: 4_096,
      scratch_gib: 8,
      root_workload: true,
      network: "default",
      gui: false,
    },
    shared_vm: {
      processors: 2,
      memory_mib: 4_096,
      disk_gib: 32,
      shared_sessions: true,
      autoscale_cpu: true,
      autoscale_memory: true,
    },
    external_agents: {
      items: [
        { agent: "codex", enabled: true },
        { agent: "claude_code", enabled: true },
      ],
    },
    acp_agents: {
      items: [
        { name: "agy", command: "agy", args: [], id: "agy", env: [], source: "preset" },
        {
          name: "opencode",
          command: "opencode",
          args: ["acp"],
          id: "opencode",
          env: [],
          source: "user",
        },
      ],
    },
  };
}

export function seedSetting(store: Store): void {
  settings.set(store, defaultSetting());
}

/** Used by other namespaces that read one value of the settings, such as the Git AI model. */
export function currentSetting(store: Store): Setting {
  let value = settings.get(store);
  if (!value) {
    value = defaultSetting();
    settings.set(store, value);
  }
  return value;
}

export const settingHandlers = {
  "setting.get": (_, { host }) => ({
    setting: currentSetting(host.store),
    watermark: host.bus.watermark("setting"),
  }),
  "setting.update": (params, { host }) => {
    const current = currentSetting(host.store);
    if (params.expected_revision !== undefined && params.expected_revision !== current.revision) {
      fail("conflict", "Cài đặt đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.", {
        current_revision: current.revision,
      });
    }
    if (params.voice !== undefined && !params.voice.voice.trim()) {
      invalid("voice.voice", "Tên giọng đọc không được để trống.");
    }
    if (params.trigger !== undefined && params.trigger.webhook_port > 65_535) {
      invalid("trigger.webhook_port", "Cổng phải từ 0 đến 65535.");
    }
    const next: Setting = { ...current, revision: current.revision + 1 };
    if (params.agent !== undefined) next.agent = params.agent;
    if (params.safety !== undefined) next.safety = params.safety;
    if (params.web_search !== undefined) next.web_search = params.web_search;
    if (params.browser !== undefined) next.browser = params.browser;
    if (params.sandbox !== undefined) next.sandbox = params.sandbox;
    if (params.budget !== undefined) next.budget = params.budget;
    if (params.routing !== undefined) next.routing = params.routing;
    if (params.git_ai !== undefined) next.git_ai = params.git_ai;
    if (params.memory !== undefined) next.memory = params.memory;
    if (params.lsp !== undefined) next.lsp = params.lsp;
    if (params.checkpoint !== undefined) next.checkpoint = params.checkpoint;
    if (params.code_graph !== undefined) next.code_graph = params.code_graph;
    if (params.context !== undefined) next.context = params.context;
    if (params.background !== undefined) next.background = params.background;
    if (params.notification !== undefined) next.notification = params.notification;
    if (params.voice !== undefined) next.voice = params.voice;
    if (params.tray !== undefined) next.tray = params.tray;
    if (params.orchestration !== undefined) next.orchestration = params.orchestration;
    if (params.trigger !== undefined) next.trigger = params.trigger;
    if (params.insight !== undefined) next.insight = params.insight;
    if (params.vm !== undefined) next.vm = params.vm;
    if (params.shared_vm !== undefined) next.shared_vm = params.shared_vm;
    if (params.external_agents !== undefined) next.external_agents = params.external_agents;
    if (params.acp_agents !== undefined) next.acp_agents = params.acp_agents;
    settings.set(host.store, next);
    host.bus.publish("setting", { type: "setting.updated", data: next });
    return next;
  },
} satisfies Handlers;
