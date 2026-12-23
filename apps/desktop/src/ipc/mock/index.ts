import type {
  AgentInfo,
  AcpAgentConfig,
  AcpAgentInfo,
  ApiCallLogEntry,
  BrowserRunState,
  ChangeSetFile,
  ChangeSetSummary,
  ContentBlock,
  ErrorCode,
  FileChangeStatus,
  FsReadResult,
  FsTreeEntry,
  FsTreeResult,
  HostSettings,
  HostUpdate,
  ManagerSummaryResult,
  ModelCatalogEntry,
  ModelRef,
  OrchAttentionItem,
  OrchChange,
  OrchDispatch,
  OrchGate,
  OrchMessage,
  OrchRun,
  OrchTask,
  OrchTrigger,
  OrchTriggerInput,
  OrchTriggerState,
  ProviderInfo,
  ReviewConflict,
  ReviewNote,
  ReviewNoteAnchor,
  ReviewNoteSide,
  ReviewState,
  RunDetail,
  RunState,
  Schedule,
  SessionItem,
  SessionLoadResult,
  SessionSummary,
  SessionUpdate,
  TurnState,
  VersionToken,
  VmDisplayLeaseHolder,
  VmFeature,
  VmFeatureName,
  AgentVmStatusResult,
  AgentVmTemplateResult,
  ApprovalEntry,
  EmployeeProfile,
  LookAroundReport,
  MemoryUpkeepReport,
  WorktreeCleanupEntry,
  WorktreeListEntry,
  WorktreeState,
} from "../../generated/protocol";
import {
  RpcCallError,
  type GatewayDiagnostics,
  type Method,
  type MethodTypes,
  type UpdateEnvelope,
} from "../client";
import type { HostClient } from "../host";
import {
  buildDemoChangesets,
  recomputeReviewState,
  summaryOf,
  type MockChangeSet,
  type MockChangeSetFile,
  type MockHunk,
} from "./changesets";
import { buildMockGraph, createCodegraphMock, mockSource } from "./codegraph";
import {
  AGENT_REPLY,
  FIXTURE_FILES,
  FIXTURE_ROOT,
  MOCK_MARKER,
  SECOND_FIXTURE_ROOT,
  isSecretPath,
} from "./fixtures";
import { aggregateUsage, buildMockApiCalls, buildUsageRecords, type UsageRecord } from "./usage";

interface MockFile {
  content: string;
  version: VersionToken;
}

interface MockWorkspace {
  workspaceId: string;
  name: string;
  root: string;
  storageMode: "app_data" | "workspace";
  isOpen: boolean;
  openedMs: number;
  files: Map<string, MockFile>;
  nextSeq: number;
  lockedBy?: string;
}

interface MockSession {
  sessionId: string;
  workspaceId: string;
  title?: string;
  modelRef: ModelRef;
  updatedMs: number;
  events: SessionItem[];
  nextSeq: number;
  activeTurnId?: string;
  execution?: "host" | "vm";
  sharedVm?: boolean;
  vmProcessors?: number;
  vmRamMib?: number;
  vmRamMaxMib?: number;
  vmMemoryMib?: number;
  vmRootWorkload?: boolean;
  vmOnlineVcpu?: number;
  vmAutoscaleCpu?: boolean;
  vmAutoscaleMemory?: boolean;
  vmGui?: boolean;
  vmNetwork?: "default" | "proxy_only" | "offline";
}

interface MockStream {
  sessionId: string;
  turnId: string;
  queue: SessionUpdate[];
  timer: ReturnType<typeof setTimeout> | null;
  cancelled: boolean;
  blockedOn?: string;
}

interface PendingPermission {
  request: PermissionRequested;
  sessionId: string;
  turnId: string;
  stream: MockStream;
}

interface MockBrowserRun {
  runId: string;
  sessionId: string;
  url: string;
  title?: string;
  frame?: string;
  state: BrowserRunState;
}

interface MockAgentVm {
  state: "running" | "stopped" | "not_created";
  processors: number;
  onlineProcessors?: number;
  memoryMib: number;
  diskGib: number;
  diskTotalBytes: number;
  diskFreeBytes: number;
  bootId?: string;
  uptimeS?: number;
  templateState: "missing" | "building" | "ready" | "failed";
  templateVersion?: string;
  templateMessage?: string;
  sessions: { session_id: string; used_bytes: number }[];
}

interface MockState {
  workspaces: Map<string, MockWorkspace>;
  sessions: Map<string, MockSession>;
  streams: Map<string, MockStream>;
  changesets: Map<string, MockChangeSet>;
  reviewNotes: Map<string, ReviewNote>;
  reviewNoteCounter: number;
  blobs: Map<string, string | Uint8Array>;
  browserRuns: Map<string, MockBrowserRun>;
  vmDisplays: Map<
    string,
    {
      wsUrl: string;
      guestConnected: boolean;
      viewerConnected: boolean;
      holder: VmDisplayLeaseHolder;
    }
  >;
  vmTerminals: Map<string, { sessionId: string; buffer: string }>;
  terminalCounter: number;
  vmGuiTemplate: "missing" | "building" | "ready";
  agentVm: MockAgentVm;
  settings: HostSettings;
  providers: ProviderInfo[];
  credentials: Record<string, boolean>;
  gatewayQuarantines: Map<string, { error_class: string; retry_after_ms: number | null }>;
  pendingPermissions: Map<string, PendingPermission>;
  expiredPermissions: Set<string>;
  usage: UsageRecord[];
  apiCalls: ApiCallLogEntry[];
  pulledModels: ModelCatalogEntry[];
  orchRuns: Map<string, OrchRun>;
  orchTasks: Map<string, OrchTask>;
  orchDispatches: Map<string, OrchDispatch>;
  orchGates: Map<string, OrchGate>;
  orchMessages: Map<string, OrchMessage>;
  orchTriggers: Map<string, OrchTrigger>;
  orchTriggerStates: Map<string, OrchTriggerState>;
  orchAttentionItems: Map<string, OrchAttentionItem>;
  orchApprovals: ApprovalEntry[];
  orchCounter: number;
  lookAroundReports: LookAroundReport[];
  lookAroundCounter: number;
  memoryUpkeepReports: MemoryUpkeepReport[];
  upkeepCounter: number;
  employeeDocs: Map<string, { soul: string; memory: string; updated_ms: number }>;
  subscribers: Set<(update: UpdateEnvelope) => void>;
  opening: number;
  turns: number;
  sessionCounter: number;
  permissionCounter: number;
  hostSeq: number;
  clock: number;
}

type PermissionRequested = Extract<SessionUpdate, { type: "permission_requested" }>;

const MODEL_REF: ModelRef = {
  provider_id: "nvidia",
  model_id: "minimaxai/minimax-m3.1-flash",
};

const MODELS: ModelCatalogEntry[] = [
  {
    provider_id: "nvidia",
    model_id: "minimaxai/minimax-m3.1-flash",
    display_name: "MiniMax M3.1 Flash",
    free: true,
    protocol: "openai_chat",
    context_window: 262_144,
    supports_tools: true,
    supports_reasoning: true,
    has_key: true,
  },
  {
    provider_id: "openrouter",
    model_id: "recursive/flint-v1.1:free",
    display_name: "Flint v1.1 (free)",
    protocol: "openai_chat",
    context_window: 262_144,
    max_output_tokens: 235_929,
    supports_tools: true,
    supports_reasoning: true,
    has_key: false,
    free: true,
  },
  {
    provider_id: "openrouter",
    model_id: "perplexity/pplx-decider-v1.3:free",
    display_name: "Perplexity Decider (free)",
    protocol: "openai_chat",
    context_window: 32_768,
    supports_tools: false,
    supports_reasoning: false,
    has_key: false,
    free: true,
  },
  {
    provider_id: "openai",
    model_id: "gpt-5.2",
    display_name: "GPT-5.2",
    protocol: "openai_responses",
    context_window: 400_000,
    max_output_tokens: 128_000,
    supports_tools: true,
    supports_reasoning: true,
    has_key: false,
  },
  {
    provider_id: "anthropic",
    model_id: "claude-sonnet-4.5",
    display_name: "Claude Sonnet 4.5",
    protocol: "anthropic_messages",
    context_window: 200_000,
    max_output_tokens: 64_000,
    supports_tools: true,
    supports_reasoning: true,
    has_key: true,
  },
  {
    provider_id: "nvidia",
    model_id: "deepseek-ai/deepseek-v4",
    display_name: "DeepSeek V4",
    free: true,
    protocol: "openai_chat",
    supports_tools: true,
    supports_reasoning: false,
    has_key: true,
  },
  {
    provider_id: "local-llm",
    model_id: "llama-3.2-3b",
    display_name: "Llama 3.2 3B (local)",
    protocol: "openai_chat",
    max_output_tokens: 8_192,
    supports_tools: false,
    supports_reasoning: false,
    has_key: false,
    local: true,
    vram_mib: 3_072,
  },
  {
    provider_id: "gemini",
    model_id: "gemini-2.5-flash",
    display_name: "Gemini 2.5 Flash",
    protocol: "gemini_generate_content",
    context_window: 1_048_576,
    max_output_tokens: 65_536,
    supports_tools: true,
    supports_reasoning: true,
    has_key: true,
    free: true,
    rate_limit: {
      rpm_used: 3,
      rpm_limit: 15,
      tpm_used: 18_400,
      tpm_limit: 250_000,
      rpd_used: 12,
      rpd_limit: 500,
      tpd_used: 92_000,
      rpd_reset_at_ms: Date.now() + 5 * 60 * 60 * 1000,
      daily_exhausted: false,
      tier: "Free Tier",
      source: "api",
    },
  },
  {
    provider_id: "ollama",
    model_id: "qwen2.5-coder:7b",
    display_name: "Qwen 2.5 Coder 7B",
    protocol: "ollama",
    context_window: 32_768,
    supports_tools: true,
    supports_reasoning: false,
    has_key: false,
    local: true,
    vram_mib: 5_120,
  },
];

const BUILTIN_PROVIDERS: ProviderInfo[] = [
  {
    id: "nvidia",
    name: "NVIDIA NIM",
    protocol: "openai_chat",
    protocols: ["openai_chat"],
    base_url: "https://integrate.api.nvidia.com/v1",
    auth: "bearer",
    builtin: true,
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    protocol: "openai_chat",
    protocols: ["openai_chat", "openai_responses", "anthropic_messages"],
    base_url: "https://openrouter.ai/api/v1",
    auth: "bearer",
    builtin: true,
  },
  {
    id: "openai-codex",
    name: "OpenAI · Codex",
    protocol: "openai_responses",
    protocols: ["openai_responses"],
    base_url: "https://chatgpt.com",
    auth: "bearer",
    builtin: true,
  },
  {
    id: "openai",
    name: "OpenAI",
    protocol: "openai_responses",
    protocols: ["openai_responses", "openai_chat"],
    base_url: "https://api.openai.com/v1",
    auth: "bearer",
    builtin: true,
  },
  {
    id: "anthropic",
    name: "Anthropic",
    protocol: "anthropic_messages",
    protocols: ["anthropic_messages"],
    base_url: "https://api.anthropic.com/v1",
    auth: "x-api-key",
    builtin: true,
  },
  {
    id: "gemini",
    name: "Gemini",
    protocol: "gemini_generate_content",
    protocols: [
      "gemini_generate_content",
      "openai_chat",
      "gemini_live",
      "gemini_decisions",
    ],
    base_url: "https://generativelanguage.googleapis.com",
    auth: "x-goog-api-key",
    builtin: true,
  },
  {
    id: "opencode-go",
    name: "OpenCode Go",
    protocol: "openai_chat",
    protocols: ["openai_chat", "openai_responses", "anthropic_messages", "gemini_generate_content"],
    base_url: "https://opencode.ai/inference/go",
    auth: "bearer",
    builtin: true,
  },
  {
    id: "opencode-zen",
    name: "OpenCode Zen",
    protocol: "openai_chat",
    protocols: ["openai_chat", "openai_responses", "anthropic_messages", "gemini_generate_content"],
    base_url: "https://opencode.ai/zen/v1",
    auth: "bearer",
    builtin: true,
  },
  {
    id: "ollama",
    name: "Ollama",
    protocol: "ollama",
    protocols: ["ollama"],
    base_url: "http://127.0.0.1:11434",
    auth: "none",
    builtin: true,
  },
];

const CUSTOM_PROVIDER: ProviderInfo = {
  id: "local-llm",
  name: "Ollama local",
  protocol: "openai_chat",
  protocols: ["openai_chat", "openai_responses"],
  base_url: "http://127.0.0.1:11434/v1",
  auth: "bearer",
  builtin: false,
};

function checksum(content: string): string {
  // Mock-only checksum: the browser has no synchronous SHA-256, and version
  // equality is all the conflict flow needs.
  let hash = 0x811c9dc5;
  for (let index = 0; index < content.length; index += 1) {
    hash ^= content.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash.toString(16).padStart(8, "0").repeat(8);
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let index = 0; index < bytes.length; index += 1) {
    binary += String.fromCharCode(bytes[index] ?? 0);
  }
  return btoa(binary);
}

// Minimal 1x1 PNG bytes for mock browser live-view frames.
const MOCK_PNG_FRAME = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
  0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0x68, 0x60, 0xf8, 0x0f,
  0x00, 0x01, 0x04, 0x01, 0x00, 0x3f, 0x8b, 0x5f, 0xd8, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
  0x44, 0xae, 0x42, 0x60, 0x82,
]);

function emitBrowserUpdate(state: MockState, run: MockBrowserRun): void {
  notify(state, {
    method: "browser/update",
    params: {
      session_id: run.sessionId,
      run_id: run.runId,
      url: run.url,
      ...(run.title === undefined ? {} : { title: run.title }),
      ...(run.frame === undefined ? {} : { frame: run.frame }),
      state: run.state,
    },
  });
}

function mockError(message: string, data: ErrorCode, code = -32010): RpcCallError {
  return new RpcCallError({ code, message, data });
}

const MOCK_GITHUB_EVENTS = new Set(["pr_opened", "check_failed", "mention"]);
const MOCK_WEBHOOK_EVENTS = new Set([
  "pull_request.opened",
  "pull_request.edited",
  "issues.opened",
  "issues.edited",
  "workflow_run.completed",
  "check_run.completed",
  "issue_comment.created",
  "pull_request_review_comment.created",
]);
const MOCK_META_VARS = new Set([
  "event_type",
  "event_id",
  "actor",
  "repo",
  "title",
  "url",
  "trigger_id",
  "trigger_name",
]);
const MOCK_SPEC_VARS = new Set([...MOCK_META_VARS, "untrusted_content"]);

function mockInvalid(message: string): never {
  throw mockError(`invalid_params: ${message}`, { code: "invalid_params" });
}

function mockLoginValid(login: string): boolean {
  return /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$/.test(login);
}

function mockRepoValid(repo: string): boolean {
  const parts = repo.split("/");
  if (parts.length !== 2) return false;
  const [owner, name] = parts;
  if (!owner || !name || owner.length > 100 || name.length > 100) return false;
  return [owner, name].every(
    (part) =>
      !part.startsWith("-") &&
      !part.startsWith(".") &&
      !part.includes("..") &&
      /^[A-Za-z0-9._-]+$/.test(part),
  );
}

function mockBranchValid(branch: string): boolean {
  const hasForbiddenChar = Array.from(branch).some((char) => {
    const code = char.charCodeAt(0);
    return code <= 0x1f || code === 0x7f || char === " ";
  });
  return (
    branch.length > 0 &&
    branch.length <= 255 &&
    branch === branch.trim() &&
    !branch.startsWith("-") &&
    !branch.includes("..") &&
    !hasForbiddenChar
  );
}

function mockTemplateVarsValid(template: string, allowed: Set<string>): boolean {
  let rest = template;
  for (;;) {
    const start = rest.indexOf("{");
    if (start < 0) return true;
    const after = rest.slice(start + 1);
    const end = after.indexOf("}");
    if (end < 0) return false;
    if (!allowed.has(after.slice(0, end))) return false;
    rest = after.slice(end + 1);
  }
}

function mockValidWebhookSecret(secret: string): boolean {
  return (
    secret.length >= 16 &&
    secret.length <= 256 &&
    Array.from(secret).every((char) => {
      const code = char.charCodeAt(0);
      return code >= 0x21 && code <= 0x7e;
    })
  );
}

function mockSafeInteger(value: unknown, minimum: number, maximum: number): boolean {
  return (
    typeof value === "number" &&
    Number.isSafeInteger(value) &&
    value >= minimum &&
    value <= maximum
  );
}

/** Mirrors the PH20 host validation enough for desktop mock tests. */
function validateMockTriggerInput(
  trigger: OrchTriggerInput,
  externalWorkersEnabled: boolean,
): string[] {
  const name = trigger.name.trim();
  if (name.length === 0 || Array.from(name).length > 200) {
    mockInvalid("trigger name phải từ 1 đến 200 ký tự");
  }
  if (trigger.id !== undefined && !/^[a-z0-9][a-z0-9_-]{0,47}$/.test(trigger.id)) {
    mockInvalid("trigger id phải khớp [a-z0-9][a-z0-9_-]{0,47}");
  }
  if (!trigger.workspace_id.trim()) mockInvalid("workspace_id không được rỗng");

  const actors: string[] = [];
  for (const raw of trigger.allowed_actors) {
    const login = raw.trim().toLowerCase();
    if (!mockLoginValid(login)) {
      mockInvalid(`allowed_actors có login GitHub không hợp lệ: ${raw}`);
    }
    if (!actors.includes(login)) actors.push(login);
  }
  if (actors.length === 0) {
    mockInvalid("allowed_actors không được rỗng (danh sách cho phép bắt buộc)");
  }
  if (actors.length > 100) mockInvalid("allowed_actors tối đa 100 mục");

  if (trigger.kind === "github_poll") {
    if (trigger.webhook !== undefined) {
      mockInvalid("trigger github_poll không nhận webhook config");
    }
    const config = trigger.github_poll;
    if (!config) mockInvalid("trigger github_poll cần github_poll config");
    if (!mockRepoValid(config.repo)) {
      mockInvalid("github_poll.repo phải có dạng owner/name hợp lệ");
    }
    if (!Array.isArray(config.events) || config.events.length === 0) {
      mockInvalid("github_poll.events không được rỗng");
    }
    for (const event of config.events) {
      if (!MOCK_GITHUB_EVENTS.has(event)) {
        mockInvalid(`github_poll.events chưa hỗ trợ: ${event}`);
      }
    }
    if (config.branch !== undefined && !mockBranchValid(config.branch)) {
      mockInvalid("github_poll.branch không hợp lệ");
    }
    if (
      !mockSafeInteger(config.poll_interval_secs ?? 0, 0, 3600)
      || ((config.poll_interval_secs ?? 0) > 0 && (config.poll_interval_secs ?? 0) < 1)
    ) {
      mockInvalid("poll_interval_secs phải là 0 hoặc 1..=3600");
    }
    if (
      config.mention_login !== undefined &&
      !mockLoginValid(config.mention_login.trim())
    ) {
      mockInvalid("mention_login không phải login GitHub hợp lệ");
    }
  } else {
    if (trigger.github_poll !== undefined) {
      mockInvalid("trigger webhook không nhận github_poll config");
    }
    const config = trigger.webhook;
    if (!config) mockInvalid("trigger webhook cần webhook config");
    for (const key of config.event_filter ?? []) {
      if (!MOCK_WEBHOOK_EVENTS.has(key)) {
        mockInvalid(`event_filter chưa hỗ trợ: ${key}`);
      }
    }
    if (
      config.mention_login !== undefined &&
      !mockLoginValid(config.mention_login.trim())
    ) {
      mockInvalid("mention_login không phải login GitHub hợp lệ");
    }
  }

  const template = trigger.template;
  const agent = (template.agent ?? "internal").trim();
  const validAgent =
    agent === "internal" ||
    agent === "codex" ||
    agent === "claude_code" ||
    (agent.startsWith("acp:") && agent.slice(4).trim().length > 0);
  if (!validAgent) mockInvalid(`agent ${template.agent} không hỗ trợ`);
  if (agent !== "internal") {
    if ((template.isolation ?? "worktree") !== "worktree") {
      mockInvalid(`agent ${agent} chỉ chạy với isolation=worktree`);
    }
    if (!externalWorkersEnabled) {
      throw mockError(
        "policy_denied: external workers are disabled (orchestration.external_workers_enabled=false)",
        { code: "policy_denied" },
      );
    }
  }
  if (
    template.objective_template.trim().length === 0 ||
    Array.from(template.objective_template).length > 1000
  ) {
    mockInvalid("objective_template phải từ 1 đến 1000 ký tự");
  }
  if (
    template.task_title_template.trim().length === 0 ||
    Array.from(template.task_title_template).length > 300
  ) {
    mockInvalid("task_title_template phải từ 1 đến 300 ký tự");
  }
  if (
    template.task_spec_template.trim().length === 0 ||
    new TextEncoder().encode(template.task_spec_template).length > 64 * 1024
  ) {
    mockInvalid("task_spec_template phải từ 1 đến 64 KiB");
  }
  if (!mockTemplateVarsValid(template.objective_template, MOCK_META_VARS)) {
    mockInvalid("objective_template dùng biến không hỗ trợ");
  }
  if (!mockTemplateVarsValid(template.task_title_template, MOCK_META_VARS)) {
    mockInvalid("task_title_template dùng biến không hỗ trợ");
  }
  if (!mockTemplateVarsValid(template.task_spec_template, MOCK_SPEC_VARS)) {
    mockInvalid("task_spec_template dùng biến không hỗ trợ");
  }
  if (!template.task_spec_template.includes("{untrusted_content}")) {
    mockInvalid("task_spec_template phải chứa {untrusted_content}");
  }
  if (!mockSafeInteger(template.max_runs_per_hour ?? 10, 0, 1000)) {
    mockInvalid("max_runs_per_hour tối đa 1000");
  }
  if (!mockSafeInteger(template.cooldown_secs ?? 30, 0, 86_400)) {
    mockInvalid("cooldown_secs tối đa 86400");
  }
  return actors;
}

function encodeBase64Text(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function decodeBase64Text(data: string): string {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return new TextDecoder().decode(bytes);
}

function slug(text: string): string {
  const base = text.split(/[\\/]/).filter(Boolean).pop() ?? "workspace";
  return base.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "workspace";
}

function buildFiles(clock: () => number): Map<string, MockFile> {
  return new Map(
    FIXTURE_FILES.map((file) => [
      file.path,
      {
        content: file.content,
        version: {
          sha256: checksum(file.content),
          size: new TextEncoder().encode(file.content).length,
          mtime_ms: clock(),
        },
      },
    ]),
  );
}

function createWorkspace(state: MockState, root: string): MockWorkspace {
  const workspaceId = `ws-${slug(root)}`;
  const workspace: MockWorkspace = {
    workspaceId,
    name: slug(root),
    root,
    storageMode: "app_data",
    isOpen: false,
    openedMs: 0,
    files: buildFiles(() => (state.clock += 1)),
    nextSeq: 1,
  };
  state.workspaces.set(workspaceId, workspace);
  return workspace;
}

function notify(state: MockState, update: UpdateEnvelope): void {
  for (const subscriber of state.subscribers) {
    subscriber(update);
  }
}

function emitHostUpdate(state: MockState, update: HostUpdate): void {
  const seq = state.hostSeq;
  state.hostSeq += 1;
  notify(state, { method: "host/update", params: { seq, update } });
}

function emitSession(state: MockState, session: MockSession, update: SessionUpdate): void {
  const seq = session.nextSeq;
  session.nextSeq += 1;
  session.events.push({ seq, update });
  session.updatedMs = Date.now();
  notify(state, {
    method: "session/update",
    params: { session_id: session.sessionId, seq, update },
  });
}

function emitWorkspace(
  state: MockState,
  workspace: MockWorkspace,
  update: Extract<UpdateEnvelope, { method: "workspace/update" }>["params"]["update"],
): void {
  const seq = workspace.nextSeq;
  workspace.nextSeq += 1;
  notify(state, {
    method: "workspace/update",
    params: { workspace_id: workspace.workspaceId, seq, update },
  });
}

function appendEvent(session: MockSession, update: SessionUpdate): void {
  const seq = session.nextSeq;
  session.nextSeq += 1;
  session.events.push({ seq, update });
}

function lastTurnState(session: MockSession): TurnState | undefined {
  for (let index = session.events.length - 1; index >= 0; index -= 1) {
    const update = session.events[index]?.update;
    if (update?.type === "turn_completed") return update.state;
  }
  return undefined;
}

function sessionMatchesQuery(session: MockSession, query: string): boolean {
  const needle = query.toLowerCase();
  if (session.sessionId.toLowerCase().includes(needle)) return true;
  if (session.title?.toLowerCase().includes(needle)) return true;
  return session.events.some((item) => {
    if (item.update.type === "user_message") {
      return item.update.content.some(
        (block) => block.type === "text" && block.text.toLowerCase().includes(needle),
      );
    }
    if (item.update.type === "agent_message_chunk") {
      return item.update.text.toLowerCase().includes(needle);
    }
    return false;
  });
}

function sumWorkspace(
  state: MockState,
  workspace: MockWorkspace,
  query?: string,
  limit?: number,
): SessionSummary[] {
  const sessions = [...state.sessions.values()]
    .filter((session) => session.workspaceId === workspace.workspaceId)
    .filter((session) => (query && query.length > 0 ? sessionMatchesQuery(session, query) : true))
    .sort((left, right) => right.updatedMs - left.updatedMs);
  const limited = limit === undefined ? sessions : sessions.slice(0, limit);
  return limited.map((session) => ({
    session_id: session.sessionId,
    workspace_id: session.workspaceId,
    ...(session.title === undefined ? {} : { title: session.title }),
    updated_ms: session.updatedMs,
    ...(session.sharedVm ? { shared_vm: true, execution: "vm" as const } : {}),
    ...(lastTurnState(session) === undefined
      ? {}
      : { last_turn_state: lastTurnState(session) }),
  }));
}

function workspaceSummary(workspace: MockWorkspace) {
  return {
    workspace_id: workspace.workspaceId,
    root: workspace.root,
    name: workspace.name,
    storage_mode: workspace.storageMode,
    is_open: workspace.isOpen,
  };
}

function treeFor(workspace: MockWorkspace, path: string, depth: number): FsTreeEntry[] {
  const prefix = path === "" ? "" : `${path.replace(/\/+$/, "")}/`;
  const entries = new Map<string, FsTreeEntry>();
  for (const filePath of workspace.files.keys()) {
    if (!filePath.startsWith(prefix)) continue;
    const rest = filePath.slice(prefix.length);
    const slash = rest.indexOf("/");
    const entryPath = slash === -1 ? filePath : `${prefix}${rest.slice(0, slash)}`;
    entries.set(entryPath, {
      path: entryPath,
      kind: slash === -1 ? "file" : "directory",
      is_secret: slash === -1 && isSecretPath(entryPath),
      is_ignored: entryPath === "dist" || entryPath.startsWith("dist/"),
    });
  }
  const direct = [...entries.values()].sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === "directory" ? -1 : 1;
    return left.path.localeCompare(right.path);
  });
  if (depth <= 1) return direct;
  const nested: FsTreeEntry[] = [];
  for (const entry of direct) {
    if (entry.kind === "directory") nested.push(...treeFor(workspace, entry.path, depth - 1));
  }
  return [...direct, ...nested];
}

function readFile(state: MockState, workspace: MockWorkspace, path: string): FsReadResult {
  const file = workspace.files.get(path);
  if (!file) throw mockError(`Không tìm thấy tệp ${path}`, { code: "not_found" });
  const eol = file.content.includes("\r\n") ? "\r\n" : "\n";
  return {
    content: file.content,
    version: file.version,
    encoding: "utf-8",
    eol,
    bom: false,
    total_lines: file.content.split("\n").length,
    truncated: false,
  };
}

function chunkText(text: string, parts: number): string[] {
  if (text.length === 0) return [];
  const count = Math.min(parts, text.length);
  return Array.from({ length: count }, (_, index) =>
    text.slice(Math.floor((index * text.length) / count), Math.floor(((index + 1) * text.length) / count)),
  );
}

function versionFor(state: MockState, content: string): VersionToken {
  return {
    sha256: checksum(content),
    size: new TextEncoder().encode(content).length,
    mtime_ms: (state.clock += 1),
  };
}

function finishStream(state: MockState, stream: MockStream): void {
  if (stream.timer !== null) clearTimeout(stream.timer);
  stream.timer = null;
  state.streams.delete(stream.sessionId);
  const session = state.sessions.get(stream.sessionId);
  const workspace = session ? state.workspaces.get(session.workspaceId) : undefined;
  if (session) session.activeTurnId = undefined;
  if (workspace?.lockedBy === stream.turnId) {
    workspace.lockedBy = undefined;
    emitWorkspace(state, workspace, { type: "lock_changed", locked: false });
  }
}

function beginTurn(state: MockState, session: MockSession, turnId: string): MockWorkspace {
  const workspace = state.workspaces.get(session.workspaceId);
  if (!workspace) throw mockError("Workspace không tồn tại", { code: "not_found" });
  workspace.lockedBy = turnId;
  emitWorkspace(state, workspace, { type: "lock_changed", locked: true, by_turn_id: turnId });
  return workspace;
}

function nextTurnId(state: MockState): string {
  state.turns += 1;
  return `turn-mock-${state.turns}`;
}

function scheduleStream(state: MockState, stream: MockStream): void {
  const step = (): void => {
    if (stream.cancelled) return;
    const update = stream.queue.shift();
    if (!update) {
      finishStream(state, stream);
      return;
    }
    const session = state.sessions.get(stream.sessionId);
    if (!session) {
      finishStream(state, stream);
      return;
    }
    emitSession(state, session, update);
    if (update.type === "permission_requested") {
      stream.blockedOn = update.request_id;
      return;
    }
    if (update.type === "turn_completed") {
      finishStream(state, stream);
      return;
    }
    stream.timer = setTimeout(step, 30);
  };
  stream.timer = setTimeout(step, 0);
}

function permissionFor(
  state: MockState,
  session: MockSession,
  stream: MockStream,
  turnId: string,
): PermissionRequested {
  state.permissionCounter += 1;
  const requestId = `perm-${turnId}-${state.permissionCounter}`;
  const request: PermissionRequested = {
    type: "permission_requested",
    request_id: requestId,
    tool_call_id: `toolcall-${turnId}-exec`,
    category: "install_or_download",
    summary: "Cài gói npm left-pad để chạy kiểm thử cho workspace.",
    paths: [],
    command: "npm install left-pad",
    approval_token: `mock-approval-${state.permissionCounter}-${turnId}`,
    expires: "turn_end",
  };
  state.pendingPermissions.set(requestId, {
    request,
    sessionId: session.sessionId,
    turnId,
    stream,
  });
  return request;
}

function startStream(
  state: MockState,
  session: MockSession,
  turnId: string,
  content: ContentBlock[],
): void {
  beginTurn(state, session, turnId);
  const stream: MockStream = {
    sessionId: session.sessionId,
    turnId,
    queue: [],
    timer: null,
    cancelled: false,
  };
  state.streams.set(session.sessionId, stream);

  const promptText = content.map((block) => (block.type === "text" ? block.text : "")).join(" ");
  const wantsPermission = /npm|install|cài đặt/i.test(promptText);
  const wantsSearch = /web_search|tìm web/i.test(promptText);
  const wantsBrowser = /browser|trình duyệt/i.test(promptText);

  const queue: SessionUpdate[] = [
    { type: "turn_started", turn_id: turnId, model_ref: session.modelRef },
    { type: "user_message", item_id: `item-${turnId}-user`, content },
  ];

  if (wantsSearch || wantsBrowser) {
    queue.push({
      type: "routing_decided",
      turn_id: turnId,
      chosen: session.modelRef,
      cause: "auto",
      tier: "standard",
      task_type: wantsBrowser ? "browser" : "search",
      source: "deterministic",
      confidence: "0.88",
      latency_ms: 4,
    });
  }

  queue.push({
    type: "model_call_started",
    call_id: `call-${turnId}-1`,
    provider_id: session.modelRef.provider_id,
    model_id: session.modelRef.model_id,
    protocol: "openai_chat",
  });

  const reasoning =
    "Tôi cần kiểm tra cấu trúc workspace, sau đó đọc các tệp chính và tổng hợp câu trả lời ngắn gọn.";
  for (const text of chunkText(reasoning, 4)) {
    queue.push({ type: "agent_reasoning_chunk", item_id: `item-${turnId}-reasoning`, text });
  }
  for (const text of chunkText(AGENT_REPLY, 40)) {
    queue.push({ type: "agent_message_chunk", item_id: `item-${turnId}-assistant`, text });
  }
  queue.push(
    {
      type: "todo_updated",
      items: [
        { text: "Đọc cấu trúc workspace", done: true },
        { text: "Tổng hợp câu trả lời", done: false },
        { text: "Cập nhật ChangeSet", done: false },
      ],
    },
    {
      type: "tool_call",
      item_id: `item-${turnId}-tool`,
      tool_call_id: `toolcall-${turnId}`,
      tool: "read_file",
      title: "Đọc tệp src/main.ts",
      kind: "read",
      args_preview: '{"path":"src/main.ts"}',
    },
    {
      type: "tool_call_update",
      tool_call_id: `toolcall-${turnId}`,
      status: "completed",
      output_preview: 'import { createServer } from "./app";\nconst server = createServer({ port: 4310 });',
    },
  );

  if (wantsSearch) {
    queue.push(
      {
        type: "tool_call",
        item_id: `item-${turnId}-search`,
        tool_call_id: `toolcall-${turnId}-search`,
        tool: "web_search",
        title: "Tìm kiếm tài liệu",
        kind: "search",
        args_preview: '{"query":"windagent protocol v3"}',
      },
      {
        type: "tool_call_update",
        tool_call_id: `toolcall-${turnId}-search`,
        status: "completed",
        output_preview: "[1] WindAgent Protocol v3 — https://docs.example.invalid/protocol",
        citations: [
          {
            n: 1,
            title: "WindAgent Protocol v3",
            url: "https://docs.example.invalid/protocol",
            date: "2026-12-01",
            backend: "exa",
          },
          {
            n: 2,
            title: "CDP Screencast Spec",
            url: "https://chromedevtools.github.io/devtools-protocol/",
            backend: "exa",
          },
        ],
      },
    );
  }

  if (wantsBrowser) {
    const runId = `run-${turnId}`;
    const frameRef = "mock-browser-frame-1";
    state.blobs.set(frameRef, MOCK_PNG_FRAME);
    const run: MockBrowserRun = {
      runId,
      sessionId: session.sessionId,
      url: "https://accounts.example.invalid/login",
      title: "Đăng nhập tài khoản",
      frame: frameRef,
      state: "running",
    };
    state.browserRuns.set(runId, run);
    emitBrowserUpdate(state, run);
    queue.push({
      type: "browser_step",
      tool_call_id: `toolcall-${turnId}`,
      run_id: runId,
      step: 1,
      action: "navigate",
      url: run.url,
      ok: true,
    });
    state.permissionCounter += 1;
    const askId = `perm-browser-${turnId}`;
    const ask: PermissionRequested = {
      type: "permission_requested",
      request_id: askId,
      tool_call_id: `toolcall-${turnId}`,
      category: "browser_submit",
      summary: "Gửi biểu mẫu đăng nhập trên trang tài khoản.",
      paths: [run.url, "form đăng nhập"],
      approval_token: `mock-approval-browser-${state.permissionCounter}-${turnId}`,
      expires: "turn_end",
    };
    state.pendingPermissions.set(askId, {
      request: ask,
      sessionId: session.sessionId,
      turnId,
      stream,
    });
    run.state = "waiting_owner";
    emitBrowserUpdate(state, run);
    queue.push(ask);
  }

  if (wantsPermission) {
    queue.push({
      type: "tool_call",
      item_id: `item-${turnId}-exec`,
      tool_call_id: `toolcall-${turnId}-exec`,
      tool: "run_command",
      title: "Chạy npm install left-pad",
      kind: "exec",
      args_preview: '{"command":"npm install left-pad"}',
    });
    queue.push(permissionFor(state, session, stream, turnId));
    queue.push({
      type: "tool_call_update",
      tool_call_id: `toolcall-${turnId}-exec`,
      status: "completed",
      output_preview: "added 1 package in 1.2s",
    });
  }

  queue.push(
    {
      type: "model_call_finished",
      call_id: `call-${turnId}-1`,
      stop_reason: "end_turn",
      usage: { input_tokens: 1_240, output_tokens: 386, reasoning_tokens: 64, cache_tokens: 0 },
    },
    {
      type: "turn_completed",
      turn_id: turnId,
      state: "completed",
      stop_reason: "end_turn",
    },
  );

  stream.queue = queue;
  emitHostUpdate(state, { type: "usage_recorded", call_id: `call-${turnId}-1` });
  scheduleStream(state, stream);
}

function startResumeStream(
  state: MockState,
  session: MockSession,
  turnId: string,
  parentTurnId: string,
): void {
  beginTurn(state, session, turnId);
  const stream: MockStream = {
    sessionId: session.sessionId,
    turnId,
    queue: [],
    timer: null,
    cancelled: false,
  };
  state.streams.set(session.sessionId, stream);
  const queue: SessionUpdate[] = [
    { type: "turn_started", turn_id: turnId, parent_turn_id: parentTurnId, model_ref: session.modelRef },
    {
      type: "model_call_started",
      call_id: `call-${turnId}-1`,
      provider_id: session.modelRef.provider_id,
      model_id: session.modelRef.model_id,
      protocol: "openai_chat",
    },
    {
      type: "agent_message_chunk",
      item_id: `item-${turnId}-assistant`,
      text: "Tôi đã tiếp tục lượt bị gián đoạn và giữ nguyên các bước đã hoàn tất.",
    },
    {
      type: "model_call_finished",
      call_id: `call-${turnId}-1`,
      stop_reason: "end_turn",
      usage: { input_tokens: 820, output_tokens: 96, reasoning_tokens: 0, cache_tokens: 0 },
    },
    {
      type: "turn_completed",
      turn_id: turnId,
      state: "completed",
      stop_reason: "end_turn",
    },
  ];
  stream.queue = queue;
  scheduleStream(state, stream);
}

function expirePermissionsForSession(state: MockState, sessionId: string): PermissionRequested[] {
  const expired: PermissionRequested[] = [];
  for (const [requestId, pending] of state.pendingPermissions) {
    if (pending.sessionId !== sessionId) continue;
    expired.push(pending.request);
    state.pendingPermissions.delete(requestId);
    state.expiredPermissions.add(requestId);
  }
  return expired;
}

function applyDemoWorkspace(state: MockState, workspace: MockWorkspace, changesets: MockChangeSet[]): void {
  for (const changeset of changesets) {
    for (const file of changeset.files) {
      if (file.status === "deleted") {
        workspace.files.delete(file.path);
        continue;
      }
      workspace.files.set(file.path, {
        content: file.postContent,
        version: versionFor(state, file.postContent),
      });
    }
  }
}

function seedSession(
  state: MockState,
  workspace: MockWorkspace,
  sessionId: string,
  title: string,
  updatedMs: number,
  events: SessionUpdate[],
): MockSession {
  const session: MockSession = {
    sessionId,
    workspaceId: workspace.workspaceId,
    title,
    modelRef: MODEL_REF,
    updatedMs,
    events: [],
    nextSeq: 1,
  };
  for (const update of events) appendEvent(session, update);
  state.sessions.set(sessionId, session);
  return session;
}

function changesetEvents(changeset: MockChangeSet): SessionUpdate {
  return {
    type: "changeset_applied",
    changeset_id: changeset.changesetId,
    source: changeset.source,
    files: changeset.files.map((file) => ({
      path: file.path,
      status: file.status,
      added: file.added,
      removed: file.removed,
    })),
  };
}

function seedDemoSessions(
  state: MockState,
  workspace: MockWorkspace,
  changesets: MockChangeSet[],
): void {
  const first = changesets.find((changeset) => changeset.changesetId === "cs-demo-1");
  const second = changesets.find((changeset) => changeset.changesetId === "cs-demo-2");
  const now = Date.now();
  seedSession(state, workspace, "sess-demo-1", "Sửa lỗi build", now - 600_000, [
    { type: "turn_started", turn_id: "turn-demo-1", model_ref: MODEL_REF },
    {
      type: "user_message",
      item_id: "item-demo-1-user",
      content: [{ type: "text", text: "Đổi cổng server sang 4311 và thêm health check." }],
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-1-assistant",
      text: "Tôi giao phần kiểm tra cho Codex CLI và tổng hợp kết quả.",
    },
    {
      type: "subagent_started",
      child_session_id: "sess-demo-codex",
      agent: "codex",
      version: "0.48.2",
      task: "Rà soát src/app.ts và báo lỗi build.",
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-1-codex",
      text: "Codex đã rà soát xong.",
    },
    {
      type: "subagent_finished",
      child_session_id: "sess-demo-codex",
      status: "completed",
      summary_item_id: "item-codex-1-assistant",
    },
    ...(first ? [changesetEvents(first)] : []),
    { type: "turn_completed", turn_id: "turn-demo-1", state: "completed", stop_reason: "end_turn" },
    { type: "turn_started", turn_id: "turn-demo-2", model_ref: MODEL_REF },
    {
      type: "user_message",
      item_id: "item-demo-2-user",
      content: [{ type: "text", text: "Thêm peek cho Queue và ghi chú duyệt." }],
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-2-assistant",
      text: "Tôi đã thêm `peek()`, đổi `drain(limit)` và tạo ghi chú duyệt.",
    },
    {
      type: "subagent_started",
      child_session_id: "sess-demo-child",
      agent: "internal",
      task: "Thêm hàm peek cho Queue và viết test.",
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-2-subagent",
      text: "Agent con đã hoàn tất phần Queue.",
    },
    {
      type: "subagent_finished",
      child_session_id: "sess-demo-child",
      status: "completed",
      summary_item_id: "item-demo-child-assistant",
    },
    ...(second ? [changesetEvents(second)] : []),
    { type: "turn_completed", turn_id: "turn-demo-2", state: "completed", stop_reason: "end_turn" },
  ]);
  seedSession(state, workspace, "sess-demo-2", "Khảo sát workspace", now - 300_000, [
    { type: "turn_started", turn_id: "turn-demo-3", model_ref: MODEL_REF },
    {
      type: "user_message",
      item_id: "item-demo-3-user",
      content: [{ type: "text", text: "Đọc cấu trúc dự án và liệt kê các tệp chính." }],
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-3-assistant",
      text: "Tôi đang đọc cây tệp thì lượt chạy bị gián đoạn.",
    },
    {
      type: "turn_completed",
      turn_id: "turn-demo-3",
      state: "interrupted",
      stop_reason: "interrupted",
    },
  ]);
  seedSession(state, workspace, "sess-demo-child", "Agent con: Queue.peek", now - 450_000, [
    { type: "turn_started", turn_id: "turn-demo-child", model_ref: MODEL_REF },
    {
      type: "user_message",
      item_id: "item-demo-child-user",
      content: [{ type: "text", text: "Thêm hàm peek cho Queue và viết test." }],
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-child-assistant",
      text: "Đã thêm `peek()` và test tương ứng.",
    },
    {
      type: "turn_completed",
      turn_id: "turn-demo-child",
      state: "completed",
      stop_reason: "end_turn",
    },
  ]);
  seedSession(state, workspace, "sess-demo-codex", "Agent ngoài: Codex", now - 500_000, [
    { type: "turn_started", turn_id: "turn-demo-codex", model_ref: MODEL_REF },
    {
      type: "user_message",
      item_id: "item-demo-codex-user",
      content: [{ type: "text", text: "Rà soát src/app.ts và báo lỗi build." }],
    },
    {
      type: "agent_message_chunk",
      item_id: "item-codex-1-assistant",
      text: "Không có lỗi build; đã kiểm tra src/app.ts.",
    },
    {
      type: "turn_completed",
      turn_id: "turn-demo-codex",
      state: "completed",
      stop_reason: "end_turn",
    },
  ]);
  seedSession(state, workspace, "sess-demo-3", "Viết tài liệu", now - 900_000, [
    { type: "turn_started", turn_id: "turn-demo-4", model_ref: MODEL_REF },
    {
      type: "routing_decided",
      turn_id: "turn-demo-4",
      chosen: MODEL_REF,
      cause: "auto",
      tier: "standard",
      task_type: "documentation",
      source: "decision_model",
      classifier: { provider_id: "ollama", model_id: "qwen2.5:1.5b" },
      confidence: "0.93",
      latency_ms: 42,
    },
    {
      type: "user_message",
      item_id: "item-demo-4-user",
      content: [{ type: "text", text: "Tóm tắt kiến trúc workspace." }],
    },
    {
      type: "tool_call",
      item_id: "item-demo-4-search",
      tool_call_id: "toolcall-demo-4-search",
      tool: "web_search",
      title: "Tìm tài liệu kiến trúc",
      kind: "search",
      args_preview: '{"query":"windagent workspace changeset"}',
    },
    {
      type: "tool_call_update",
      tool_call_id: "toolcall-demo-4-search",
      status: "completed",
      output_preview: "[1] Kiến trúc Workspace Engine — https://docs.example.invalid/workspace",
      citations: [
        {
          n: 1,
          title: "Kiến trúc Workspace Engine",
          url: "https://docs.example.invalid/workspace",
          date: "2026-12-05",
          backend: "gemini_grounding",
        },
      ],
    },
    {
      type: "agent_message_chunk",
      item_id: "item-demo-4-assistant",
      text: "Workspace dùng event log, index SQLite và ChangeSet nguyên tử.",
    },
    { type: "turn_completed", turn_id: "turn-demo-4", state: "completed", stop_reason: "end_turn" },
  ]);
}

function seedMockOrchestration(state: MockState, now: number): void {
  const run: OrchRun = {
    id: "run-mock-1",
    objective: "Xây dựng API quản lý công việc",
    coordinator_session_id: "sess-demo-1",
    created_ms: now - 240_000,
    updated_ms: now - 30_000,
  };
  state.orchRuns.set(run.id, run);
  const makeTask = (
    id: string,
    title: string,
    spec: string,
    deps: string[],
    taskState: OrchTask["state"],
    attempt: number,
    note?: string,
  ): OrchTask => ({
    id,
    run_id: run.id,
    title,
    spec,
    deps,
    state: taskState,
    attempt,
    ...(note ? { note } : {}),
    created_ms: now - 200_000 + state.orchTasks.size * 1_000,
    updated_ms: now - 40_000,
  });
  const taskOne = makeTask(
    "task-mock-1",
    "Thiết kế lược đồ dữ liệu",
    "Mô tả thực thể công việc, người dùng và quan hệ giữa chúng.",
    [],
    "completed",
    1,
    "[status:completed] Đã xong lược đồ.",
  );
  const taskTwo = makeTask(
    "task-mock-2",
    "Viết API công việc",
    "CRUD công việc kèm xác thực.",
    [taskOne.id],
    "dispatched",
    1,
    "[status:in-progress] Đang viết route POST /tasks.",
  );
  const taskThree = makeTask(
    "task-mock-3",
    "Viết kiểm thử tích hợp",
    "Kiểm thử CRUD và phân quyền.",
    [taskTwo.id],
    "blocked",
    0,
  );
  const taskFour = makeTask(
    "task-mock-4",
    "Sửa lỗi kiểm thử",
    "Sửa lỗi kiểm thử thất bại ở bước tạo công việc.",
    [],
    "ready",
    1,
    "[status:todo] Đang điều tra lỗi.",
  );
  for (const task of [taskOne, taskTwo, taskThree, taskFour]) state.orchTasks.set(task.id, task);
  const dispatches: OrchDispatch[] = [
    {
      id: "disp-mock-1",
      run_id: run.id,
      task_id: taskOne.id,
      state: "completed",
      outcome: "succeeded",
      summary: "Lược đồ dữ liệu đã hoàn tất.",
      files_modified: ["docs/schema.md"],
      worker: { agent: "internal", isolation: "shared", state: "succeeded", session_id: "sess-demo-2" },
      depth: 1,
      created_ms: now - 190_000,
      updated_ms: now - 100_000,
    },
    {
      id: "disp-mock-2",
      run_id: run.id,
      task_id: taskTwo.id,
      state: "dispatched",
      worker: {
        agent: "codex",
        model_ref: MODEL_REF,
        effort: "high",
        isolation: "worktree",
        worktree_id: "wt-mock-2",
        state: "ready",
        session_id: "sess-demo-child",
      },
      depth: 1,
      files_modified: ["src/tasks.ts"],
      changeset_id: "cs-demo-1",
      created_ms: now - 90_000,
      updated_ms: now - 30_000,
    },
    {
      id: "disp-mock-3",
      run_id: run.id,
      task_id: taskFour.id,
      state: "failed",
      outcome: "failed",
      summary: "Kiểm thử thất bại: thiếu xác thực.",
      files_modified: [],
      worker: {
        agent: "internal",
        isolation: "shared",
        state: "failed",
        last_error: "Kiểm thử thất bại",
        session_id: "sess-demo-3",
      },
      depth: 1,
      created_ms: now - 60_000,
      updated_ms: now - 50_000,
    },
  ];
  for (const dispatch of dispatches) state.orchDispatches.set(dispatch.id, dispatch);
  state.orchGates.set("gate-mock-1", {
    id: "gate-mock-1",
    run_id: run.id,
    task_id: taskThree.id,
    question: "Dùng PostgreSQL hay SQLite cho kiểm thử?",
    options: ["PostgreSQL", "SQLite"],
    state: "pending",
    created_ms: now - 45_000,
  });
  state.orchMessages.set("msg-mock-1", {
    id: "msg-mock-1",
    run_id: run.id,
    dispatch_id: "disp-mock-2",
    kind: "question",
    from: "agent:codex",
    to: `run:${run.id}`,
    subject: "Cần xác nhận định dạng lỗi",
    body: "Trả lỗi 400 kèm mã lỗi hay chỉ thông điệp?\n\nOptions:\n- Kèm mã lỗi\n- Chỉ thông điệp",
    created_ms: now - 35_000,
  });
  state.orchMessages.set("msg-mock-approval", {
    id: "msg-mock-approval",
    run_id: run.id,
    dispatch_id: "disp-mock-2",
    kind: "approval",
    from: "system",
    to: `run:${run.id}`,
    subject: "approval needed: delete — Xóa tệp tạm tmp/build.log",
    body:
      "task: task-mock-2\ndispatch: disp-mock-2\nworker: codex (worktree)\n" +
      "approval_id: appr-mock-1\ncategory: delete\naction: Xóa tệp tạm tmp/build.log\n" +
      "reason: Xóa tệp tạm sau khi kiểm thử.\ndetails:\ntmp/build.log\nscope: coordinator\n\n" +
      "The human approval inbox received the same request. The first answer wins.\n" +
      "Reply with the orch_reply tool on this message, passing decision \"allow\" or \"deny\" and a\n" +
      "short reason in body (decision is required for approval messages):\n" +
      "  decision: \"allow\" | \"deny\", body: \"<reason>\"\n" +
      "Coordinator allow decisions run through the G7 safety judge before taking effect.",
    created_ms: now - 20_000,
  });
  state.orchApprovals.push({
    run_id: run.id,
    session_id: "sess-demo-child",
    category: "delete",
    reason: "Xóa tệp tạm sau khi kiểm thử.",
    details: "tmp/build.log",
    action_key: "disp-mock-2:abc123",
    since_at_ms: now - 20_000,
    dispatch_id: "disp-mock-2",
  });
  state.orchAttentionItems.set("attn_run-mock-1", {
    id: "attn_run-mock-1",
    kind: "trigger_result",
    run_id: run.id,
    workspace_id: "ws-mock",
    trigger_id: "gh-ci",
    trigger_name: "GitHub CI",
    trigger_kind: "github_poll",
    event_id: "check_failed:owner/repo:12345",
    event_type: "check_failed",
    repo: "owner/repo",
    check_id: "12345",
    event_title: "CI run 12345: CI",
    outcome: "succeeded",
    summary: "Đã sửa lỗi kiểm thử và kiểm tra lại thành công.",
    changeset_id: "cs-demo-1",
    worktree_id: "wt-mock-2",
    created_ms: now - 15_000,
    updated_ms: now - 15_000,
  });
}

function noteSideLines(changeset: MockChangeSet, path: string, side: ReviewNoteSide): string[] {
  const file =
    changeset.files.find((candidate) => candidate.path === path) ??
    changeset.files.find((candidate) => candidate.oldPath === path);
  if (!file) throw mockError("Tệp không thuộc ChangeSet", { code: "not_found" });
  const text = side === "old" ? file.preContent : file.postContent;
  const lines = text.split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
  return lines;
}

function makeMockAnchor(lines: string[], start: number, end: number): ReviewNoteAnchor {
  return {
    line_text: lines[start - 1] ?? "",
    context_before: lines.slice(Math.max(0, start - 1 - 3), start - 1),
    context_after: lines.slice(end, Math.min(lines.length, end + 3)),
    outdated: false,
  };
}

function publicFile(file: MockChangeSetFile): ChangeSetFile {
  return {
    path: file.path,
    status: file.status as FileChangeStatus,
    hunks: file.hunks.map((hunk: MockHunk) => ({
      hunk_id: hunk.hunk_id,
      old_start: hunk.old_start,
      old_lines: hunk.old_lines,
      new_start: hunk.new_start,
      new_lines: hunk.new_lines,
      preview: hunk.preview,
      review_state: hunk.reviewState,
    })),
    review_state: file.reviewState,
    added: file.added,
    removed: file.removed,
    ...(file.oldPath === undefined ? {} : { old_path: file.oldPath }),
    ...(file.preRef === undefined ? {} : { pre_content_ref: file.preRef }),
    ...(file.postRef === undefined ? {} : { post_content_ref: file.postRef }),
    binary: file.binary,
  };
}

function changesetConflict(
  state: MockState,
  workspace: MockWorkspace,
  file: MockChangeSetFile,
  reason: string,
  hunk?: MockHunk,
): ReviewConflict {
  const current = workspace.files.get(file.path);
  return {
    path: file.path,
    expected: versionFor(state, file.postContent),
    actual: current?.version ?? {
      sha256: checksum(""),
      size: 0,
      mtime_ms: state.clock,
    },
    ...(hunk === undefined ? {} : { hunk_id: hunk.hunk_id }),
    reason,
  };
}

function revertHunk(
  state: MockState,
  workspace: MockWorkspace,
  file: MockChangeSetFile,
  hunk: MockHunk,
): boolean {
  const current = workspace.files.get(file.path);
  if (!current) return false;
  const lines = current.content.split("\n");
  const start = hunk.new_start - 1;
  const slice = lines.slice(start, start + hunk.newLines.length);
  if (slice.length !== hunk.newLines.length) return false;
  for (let index = 0; index < hunk.newLines.length; index += 1) {
    if (slice[index] !== hunk.newLines[index]) return false;
  }
  lines.splice(start, hunk.newLines.length, ...hunk.oldLines);
  const content = lines.join("\n");
  workspace.files.set(file.path, { content, version: versionFor(state, content) });
  return true;
}

function revertFileContent(
  state: MockState,
  workspace: MockWorkspace,
  file: MockChangeSetFile,
): boolean {
  if (file.status === "added") {
    workspace.files.delete(file.path);
    return true;
  }
  workspace.files.set(file.path, {
    content: file.preContent,
    version: versionFor(state, file.preContent),
  });
  return true;
}

function markFileState(file: MockChangeSetFile, state: ReviewState): void {
  for (const hunk of file.hunks) hunk.reviewState = state;
  file.reviewState = state;
}

function reviewOne(
  state: MockState,
  workspace: MockWorkspace,
  changeset: MockChangeSet,
  params: MethodTypes["changeset/review"]["params"],
): {
  reverted: string[];
  touched: Set<string>;
  conflicts: ReviewConflict[];
} {
  const reverted: string[] = [];
  const touched = new Set<string>();
  const conflicts: ReviewConflict[] = [];
  const targetFiles =
    params.scope === "file"
      ? changeset.files.filter((file) => params.targets.includes(file.path))
      : changeset.files;

  if (params.scope === "hunk") {
    for (const target of params.targets) {
      const file = changeset.files.find((candidate) =>
        candidate.hunks.some((hunk) => hunk.hunk_id === target),
      );
      const hunk = file?.hunks.find((candidate) => candidate.hunk_id === target);
      if (!file || !hunk) continue;
      if (params.action === "keep") {
        hunk.reviewState = "kept";
        continue;
      }
      if (hunk.conflict || !revertHunk(state, workspace, file, hunk)) {
        hunk.reviewState = "conflict";
        conflicts.push(
          changesetConflict(
            state,
            workspace,
            file,
            "Hunk không còn khớp ngữ cảnh hiện tại.",
            hunk,
          ),
        );
        continue;
      }
      hunk.reviewState = "reverted";
      reverted.push(target);
      touched.add(file.path);
    }
  } else {
    for (const file of targetFiles) {
      if (params.action === "keep") {
        markFileState(file, "kept");
        continue;
      }
      const conflicting = file.hunks.find(
        (hunk) => hunk.conflict && hunk.reviewState === "unreviewed",
      );
      if (conflicting) {
        conflicting.reviewState = "conflict";
        conflicts.push(
          changesetConflict(
            state,
            workspace,
            file,
            "Hunk không còn khớp ngữ cảnh hiện tại.",
            conflicting,
          ),
        );
        continue;
      }
      if (!revertFileContent(state, workspace, file)) {
        conflicts.push(
          changesetConflict(state, workspace, file, "Không thể hoàn tác tệp này."),
        );
        continue;
      }
      markFileState(file, "reverted");
      reverted.push(file.path);
      touched.add(file.path);
    }
  }

  recomputeReviewState(changeset);
  return { reverted, touched, conflicts };
}

function mockModelHealth(model: ModelCatalogEntry): ModelCatalogEntry["health"] {
  switch (model.provider_id) {
    case "openai":
      return { state: "open", retry_at_ms: Date.now() + 10 * 60_000 };
    case "nvidia":
    case "openrouter":
      return { state: "healthy" };
    case "anthropic":
      return { state: "degraded" };
    default:
      return { state: "unknown" };
  }
}

function mockGatewayDiagnostics(state: MockState): GatewayDiagnostics {
  const now = Date.now();
  const models = [...MODELS, ...state.pulledModels].flatMap((model) => {
    const health = mockModelHealth(model);
    if (health === undefined) return [];
    return [{
      provider_id: model.provider_id,
      model_id: model.model_id,
      state: health.state,
      failures: health.state === "open" ? 5 : health.state === "degraded" ? 1 : 0,
      retry_after_ms: health.retry_at_ms === undefined
        ? null
        : Math.max(0, Number(health.retry_at_ms) - now),
    }];
  });
  const providers = [...state.gatewayQuarantines.entries()].map(([provider_id, entry]) => ({
    provider_id,
    quarantined: true,
    error_class: entry.error_class,
    retry_after_ms: entry.retry_after_ms,
  }));
  const policy = state.settings.routing?.policy;
  return {
    uptime_ms: 12_000,
    policy: {
      max_derived_candidates: Number(policy?.max_derived_candidates ?? 12),
      all_blocked_wait_ms: Number(policy?.all_blocked_wait_ms ?? 2_000),
      adaptive_pacing: policy?.adaptive_pacing ?? true,
      pacing_interval_ms: Number(policy?.pacing_interval_ms ?? 50),
      max_inflight_per_provider: Number(policy?.max_inflight_per_provider ?? 4),
      quality_guard: policy?.quality_guard ?? true,
      auth_quarantine_cooldown_ms: Number(policy?.auth_quarantine_cooldown_s ?? 300) * 1_000,
      quota_quarantine_cooldown_ms: Number(policy?.quota_quarantine_cooldown_s ?? 60) * 1_000,
    },
    counters: {
      calls_total: state.apiCalls.length,
      calls_ok: state.apiCalls.filter((call) => call.ok === true).length,
      calls_error: state.apiCalls.filter((call) => call.ok === false).length,
      attempts_total: state.apiCalls.length,
      retries_total: 0,
      reroutes_failover: 0,
      reroutes_budget_downgrade: 0,
      breaker_opens_total: models.filter((model) => model.state === "open").length,
      provider_quarantines_total: providers.length,
      provider_quarantine_clears_total: 0,
      all_blocked_total: 0,
      all_blocked_waits_total: 0,
    },
    models,
    providers,
    rate_limits: [],
    recent_events: providers.map((provider) => ({
      ts_ms: now - 5_000,
      event_id: "gw.quarantine_open",
      kind: "quarantine_open",
      provider_id: provider.provider_id,
      model_id: null,
      detail: "cách ly provider (auth)",
    })),
  };
}

function budgetSpent(
  state: MockState,
  budget: NonNullable<HostSettings["budgets"]>[number],
): number {
  const now = Date.now();
  const start =
    budget.period === "day"
      ? new Date(now).toISOString().slice(0, 10)
      : new Date(now - 29 * 24 * 60 * 60 * 1000).toISOString().slice(0, 10);
  let spent = 0;
  for (const record of state.usage) {
    if (record.day < start) continue;
    if (budget.scope === "provider" && record.providerId !== budget.provider_id) continue;
    spent += record.costUsd;
  }
  return spent;
}

interface MockVmFeatureInput {
  running: boolean;
  root: boolean;
  processors: number;
  memoryMib: number;
  capacityMib: number;
  gui: boolean;
  guiTemplateReady: boolean;
  displayConnected: boolean;
  network: "default" | "proxy_only" | "offline";
}

function mockVmFeature(
  name: VmFeatureName,
  supported: boolean,
  active: boolean,
  limitation?: string,
): VmFeature {
  return limitation === undefined
    ? { name, supported, active }
    : { name, supported, active, limitation };
}

function mockVmFeatures(input: MockVmFeatureInput): VmFeature[] {
  const networkBlocksGuestd = input.network === "offline" || input.network === "proxy_only";
  // Bản này chưa bật daemon guest nên guestd/concurrent_exec chưa hỗ trợ.
  const guestdSupported = false;
  const growSupported = input.capacityMib > input.memoryMib;
  const hotplugSupported = input.processors > 1;
  const guiSupported = input.gui && input.guiTemplateReady;
  const guiLimitation = !input.gui
    ? "Phiên chưa bật GUI"
    : !input.guiTemplateReady
      ? "Chưa build template GUI (vm/gui_template)"
      : undefined;
  return [
    mockVmFeature(
      "guestd",
      guestdSupported,
      false,
      networkBlocksGuestd
        ? "Preset mạng này chặn kênh daemon guest"
        : "Daemon guest chưa được bật trong bản này",
    ),
    mockVmFeature(
      "concurrent_exec",
      guestdSupported,
      false,
      "Lệnh trong VM chạy tuần tự (chưa có daemon guest)",
    ),
    mockVmFeature(
      "memory_grow",
      growSupported,
      growSupported && input.running,
      growSupported ? undefined : "Phiên không dự trữ RAM mở rộng (ram_max_mib)",
    ),
    mockVmFeature(
      "memory_shrink",
      false,
      false,
      "Kernel guest chưa bật CONFIG_MEMORY_HOTREMOVE nên chưa giảm được RAM khi đang chạy",
    ),
    mockVmFeature(
      "cpu_hotplug",
      hotplugSupported,
      hotplugSupported && input.running,
      hotplugSupported ? undefined : "Máy ảo chỉ có 1 vCPU nên không bật/tắt nóng được",
    ),
    mockVmFeature(
      "display",
      input.root,
      input.root && input.displayConnected && input.running,
      input.root ? undefined : "Màn hình cần root trong guest",
    ),
    mockVmFeature("gui_tools", guiSupported, guiSupported && input.running, guiLimitation),
    mockVmFeature("vsock", false, false, "Kernel guest chưa bật CONFIG_VSOCKETS"),
    mockVmFeature("root", true, input.root && input.running),
  ];
}

function mockAgentVmStatus(vm: MockAgentVm): AgentVmStatusResult {
  const running = vm.state === "running";
  return {
    name: "default",
    state: vm.state,
    pid: running ? 4312 : undefined,
    processors: vm.processors,
    online_processors: running ? (vm.onlineProcessors ?? vm.processors) : undefined,
    memory_mib: vm.memoryMib,
    disk_gib: vm.diskGib,
    boot_id: running ? vm.bootId : undefined,
    uptime_s: running ? vm.uptimeS : undefined,
    template_state: vm.templateState,
    template_ready: vm.templateState === "ready",
    template_missing: vm.templateState !== "ready",
    template_version: vm.templateState === "ready" ? vm.templateVersion : undefined,
    disk_total_bytes: vm.diskTotalBytes,
    disk_free_bytes: vm.diskFreeBytes,
    mem_total_mib: running ? vm.memoryMib : undefined,
    mem_available_mib: running ? Math.floor(vm.memoryMib * 0.6) : undefined,
    sessions: vm.sessions,
  };
}

function mockAgentVmTemplate(vm: MockAgentVm): AgentVmTemplateResult {
  return {
    state: vm.templateState,
    version: vm.templateState === "ready" ? vm.templateVersion : undefined,
    path:
      vm.templateState === "ready"
        ? "mock/templates/agent-1.ext4"
        : undefined,
    size_bytes: vm.templateState === "ready" ? 6 * 1024 * 1024 * 1024 : undefined,
    message: vm.templateMessage,
  };
}

const MOCK_EMPLOYEE: EmployeeProfile = {
  id: "emp-mock-1",
  name: "An Nguyễn",
  title: "Kỹ sư phần mềm",
  department_id: "dept-eng",
  role_template: "worker",
  harness: { type: "native" },
  model_policy: { free_first: true, light: [], standard: [], strong: [] },
  skills: [],
  mcp_servers: [],
  acp_agents: [],
  connector_accounts: [],
  execution: "host",
  max_parallel_runs: 1,
  autonomy: "ask_always",
  enabled: true,
  created_ms: 1_700_000_000_000,
  updated_ms: 1_700_000_000_000,
};

export function createMockHost(): HostClient {
  const state: MockState = {
    workspaces: new Map(),
    sessions: new Map(),
    streams: new Map(),
    changesets: new Map(),
    reviewNotes: new Map(),
    reviewNoteCounter: 0,
    blobs: new Map(),
    browserRuns: new Map(),
    vmDisplays: new Map(),
    vmTerminals: new Map(),
    terminalCounter: 0,
    vmGuiTemplate: "missing",
    agentVm: {
      state: "running",
      processors: 2,
      onlineProcessors: 2,
      memoryMib: 4096,
      diskGib: 32,
      diskTotalBytes: 32 * 1024 * 1024 * 1024,
      diskFreeBytes: 24 * 1024 * 1024 * 1024,
      bootId: "6f1c2d3e-4a5b-6789-abcd-ef0123456789",
      uptimeS: 86400,
      templateState: "missing",
      sessions: [{ session_id: "sess-demo-1", used_bytes: 2 * 1024 * 1024 * 1024 }],
    },
    settings: {
      default_model: MODEL_REF,
      summary_model: MODEL_REF,
      max_steps: 200,
      command_timeout_s: 120,
      worktree_check_command: "bun run check",
      external_agents: [
        { agent: "codex", enabled: true },
        { agent: "claude_code", enabled: false },
      ],
      acp_agents: [],
      budgets: [
        { id: "budget-total-day", scope: "total", period: "day", limit_usd: "1.5" },
        {
          id: "budget-nvidia-day",
          scope: "provider",
          provider_id: "nvidia",
          period: "day",
          limit_usd: "0.4",
        },
      ],
      routing: {
        free_first: true,
        fallback_chain: [
          { provider_id: "openrouter", model_id: "recursive/flint-v1.1:free" },
        ],
        breaker: { failures: 5, window_s: 60, cooldown_s: 60 },
      },
      auto_model: {
        classifier: { backend: "ollama", model: "qwen2.5-coder:7b" },
        deadline_ms: 400,
        tiers: {
          light: [
            { provider_id: "openrouter", model_id: "recursive/flint-v1.1:free" },
            { provider_id: "ollama", model_id: "qwen2.5-coder:7b" },
          ],
          standard: [
            { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" },
          ],
          strong: [{ provider_id: "anthropic", model_id: "claude-sonnet-4.5" }],
        },
      },
      orchestration: {
        enabled: true,
        circuit_breaker_failures: 3,
        coordinator_can_approve: true,
      },
    },
    providers: [...BUILTIN_PROVIDERS, { ...CUSTOM_PROVIDER }],
    credentials: {
      nvidia: true,
      openrouter: false,
      openai: false,
      "openai-codex": false,
      anthropic: true,
      ollama: true,
      "local-llm": false,
      gemini: false,
      exa: false,
    },
    gatewayQuarantines: new Map([
      ["openai", { error_class: "auth", retry_after_ms: Date.now() + 300_000 }],
    ]),
    pendingPermissions: new Map(),
    expiredPermissions: new Set(),
    usage: buildUsageRecords(Date.now()),
    apiCalls: buildMockApiCalls(Date.now()),
    pulledModels: [],
    orchRuns: new Map(),
    orchTriggers: new Map(),
    orchTriggerStates: new Map(),
    orchAttentionItems: new Map(),
    orchTasks: new Map(),
    orchDispatches: new Map(),
    orchGates: new Map(),
    orchMessages: new Map(),
    orchApprovals: [],
    orchCounter: 0,
    lookAroundReports: [
      {
        id: "lar-mock-1",
        created_ms: Date.now() - 120_000,
        trigger_kind: "schedule",
        status: "ok",
        summary: "1 đề xuất đang chờ bạn xem.",
        suggestions: [
          {
            title: "Xem lại run đang kẹt",
            detail:
              "Run Xây dựng API quản lý công việc đang chờ quyết định của bạn.",
            ref_kind: "run",
            ref_id: "run-mock-1",
          },
        ],
        input_counts: { runs: 1, gates: 1, pr: 0, ci: 0 },
      },
    ],
    lookAroundCounter: 1,
    memoryUpkeepReports: [],
    upkeepCounter: 0,
    employeeDocs: new Map([
      [
        "emp-mock-1",
        {
          soul: "# An Nguyễn\n\nVai trò: Kỹ sư phần mềm.\n",
          memory: "- Ghi chú: luôn chạy kiểm thử trước khi báo xong.\n",
          updated_ms: Date.now() - 60_000,
        },
      ],
    ]),
    subscribers: new Set(),
    opening: 0,
    turns: 20,
    sessionCounter: 3,
    permissionCounter: 0,
    hostSeq: 1,
    clock: 1_700_000_000_000,
  };

  const demo = createWorkspace(state, FIXTURE_ROOT);
  createWorkspace(state, SECOND_FIXTURE_ROOT);
  demo.openedMs = Date.now() - 60_000;
  demo.isOpen = true;
  const demoChangesets = buildDemoChangesets(demo.workspaceId);
  for (const changeset of demoChangesets) {
    changeset.modelRef = MODEL_REF;
    changeset.toolCallId = `toolcall-${changeset.turnId ?? "demo"}`;
    state.changesets.set(changeset.changesetId, changeset);
    for (const file of changeset.files) {
      if (file.preRef) state.blobs.set(file.preRef, file.preContent);
      if (file.postRef) state.blobs.set(file.postRef, file.postContent);
    }
  }
  applyDemoWorkspace(state, demo, demoChangesets);
  seedDemoSessions(state, demo, demoChangesets);
  seedMockOrchestration(state, Date.now());

  function workspaceById(id: string): MockWorkspace {
    const workspace = state.workspaces.get(id);
    if (!workspace) throw mockError("Workspace không tồn tại", { code: "not_found" });
    return workspace;
  }

  function sessionById(id: string): MockSession {
    const session = state.sessions.get(id);
    if (!session) throw mockError("Phiên không tồn tại", { code: "not_found" });
    return session;
  }

  function changesetById(id: string): MockChangeSet {
    const changeset = state.changesets.get(id);
    if (!changeset) throw mockError("ChangeSet không tồn tại", { code: "not_found" });
    return changeset;
  }

  function listChangesets(params: MethodTypes["changeset/list"]["params"]): ChangeSetSummary[] {
    return [...state.changesets.values()]
      .filter((changeset) => {
        if (params.workspace_id && changeset.workspaceId !== params.workspace_id) return false;
        if (params.session_id && changeset.sessionId !== params.session_id) return false;
        if (params.turn_id && changeset.turnId !== params.turn_id) return false;
        if (params.review_state !== undefined && changeset.reviewState !== params.review_state) {
          return false;
        }
        if (params.status !== undefined && changeset.status !== params.status) return false;
        return true;
      })
      .sort((left, right) => right.createdMs - left.createdMs)
      .map(summaryOf);
  }

  const schedules = new Map<string, Schedule>();
  const runs = new Map<string, RunDetail>();
  const probedAgents = new Map<string, string>();
  let nextSchedule = 0;
  let nextRun = 0;

  function scheduleById(id: string) {
    const schedule = schedules.get(id);
    if (!schedule) throw mockError("Không tìm thấy lịch", { code: "not_found" });
    return schedule;
  }

  function runById(id: string) {
    const run = runs.get(id);
    if (!run) throw mockError("Không tìm thấy lần chạy", { code: "not_found" });
    return run;
  }

  const activeRun = (run: RunDetail) => ["queued", "running", "needs_approval"].includes(run.state);
  const conflict = (run: RunDetail) => mockError("Trạng thái lần chạy đã thay đổi", {
    code: "run_state_conflict", run_id: run.id, state: run.state,
  });
  const notifySchedule = (schedule_id: string) => notify(state, { method: "schedules/changed", params: { schedule_id } });
  const pendingRuns = () => [...runs.values()].filter((run) => run.state === "needs_approval" && run.pending_approval);

  function recordRun(run: RunDetail, next: RunState) {
    const wasPending = run.state === "needs_approval";
    run.state = next;
    runs.set(run.id, run);
    const event = { run_id: run.id, schedule_id: run.schedule_id, state: next };
    notify(state, { method: "runs/changed", params: event });
    if (wasPending) notify(state, { method: "approvals/changed", params: { pending_count: pendingRuns().length } });
    return { run_id: run.id, state: next };
  }

  function cancelRun(run: RunDetail) {
    run.finished_at_ms = Date.now();
    run.pending_approval = undefined;
    return recordRun(run, "cancelled");
  }

  function requeueRun(run: RunDetail) {
    run.attempt += 1;
    run.pending_approval = undefined;
    run.finished_at_ms = undefined;
    run.error = undefined;
    return recordRun(run, "queued");
  }

  function acpConfigs() {
    const configs = new Map<string, AcpAgentConfig>(["opencode", "agy"].map((id) => [
      id, { id, name: id, command: id, args: ["acp"], source: "preset" },
    ]));
    for (const config of state.settings.acp_agents) configs.set(config.id?.trim() ? config.id : config.name, config);
    return configs;
  }

  const acpSignature = (config: AcpAgentConfig) =>
    JSON.stringify([config.command, config.args, config.install_method, config.resolved_command]);

  function listAcp(): AcpAgentInfo[] {
    return [...acpConfigs()].map(([id, config]) => {
      const probed = probedAgents.get(id) === acpSignature(config);
      const setting = state.settings.external_agents.find((entry) =>
        [id, config.name, `acp:${config.name}`].includes(entry.agent));
      return {
        id, name: config.name, source: config.source ?? "user", command: config.command,
        resolved_command: config.resolved_command, probed,
        enabled: config.source === "preset" && id === "agy" ? probed : setting?.enabled ?? true,
      };
    });
  }

  function vmResourcesView(sessionId: string): {
    session_id: string;
    running: boolean;
    online_vcpu?: number;
    max_vcpu: number;
    mem_total_mib?: number;
    mem_available_mib?: number;
    mem_target_mib: number;
    mem_min_mib: number;
    mem_capacity_mib: number;
    autoscale_cpu: boolean;
    autoscale_memory: boolean;
  } {
    const session = state.sessions.get(sessionId);
    if (!session || session.execution !== "vm") {
      return {
        session_id: sessionId,
        running: false,
        max_vcpu: 2,
        mem_target_mib: 0,
        mem_min_mib: 0,
        mem_capacity_mib: 0,
        autoscale_cpu: true,
        autoscale_memory: false,
      };
    }
    const max = session.vmProcessors ?? 2;
    const min = session.vmRamMib ?? 4096;
    const capacity = Math.max(
      min,
      session.vmRamMaxMib ?? Math.min(Math.max(min * 4, min), 16_384),
    );
    const target = session.vmMemoryMib ?? min;
    return {
      session_id: sessionId,
      running: true,
      online_vcpu: session.vmOnlineVcpu ?? max,
      max_vcpu: max,
      mem_total_mib: target,
      mem_available_mib: Math.max(1, target - Math.round(target * 0.38)),
      mem_target_mib: target,
      mem_min_mib: min,
      mem_capacity_mib: capacity,
      autoscale_cpu: session.vmAutoscaleCpu ?? true,
      autoscale_memory: session.vmAutoscaleMemory ?? true,
    };
  }

  let displayTicket = 0;
  const nextDisplayTicket = (): string => {
    displayTicket += 1;
    return "b".repeat(60) + displayTicket.toString(16).padStart(4, "0").slice(-4);
  };

  const emitOrch = (run_id: string, change: OrchChange) =>
    notify(state, { method: "orch/update", params: { run_id, change } });
  const orchRun = (run_id: string): OrchRun => {
    const run = state.orchRuns.get(run_id);
    if (!run) throw mockError("Không tìm thấy run", { code: "not_found" });
    return run;
  };
  const orchDispatchesOf = (run_id: string) =>
    [...state.orchDispatches.values()]
      .filter((dispatch) => dispatch.run_id === run_id)
      .sort((left, right) => left.created_ms - right.created_ms || left.id.localeCompare(right.id));
  const settleOrchDispatch = (
    dispatch: OrchDispatch,
    workerState: OrchDispatch["worker"]["state"],
    summary: string,
  ) => {
    dispatch.worker.state = workerState;
    dispatch.state = "failed";
    dispatch.outcome = "failed";
    dispatch.summary = summary;
    dispatch.updated_ms = Date.now();
    const task = state.orchTasks.get(dispatch.task_id);
    if (task && task.state === "dispatched") {
      task.state = "ready";
      task.updated_ms = Date.now();
      emitOrch(dispatch.run_id, { type: "task_upserted", task: structuredClone(task) });
    }
    emitOrch(dispatch.run_id, { type: "dispatch_upserted", dispatch: structuredClone(dispatch) });
  };

  const WT_DAY_MS = 86_400_000;
  const mockWorktrees: WorktreeListEntry[] = [
    {
      worktree_id: "wt-mock-clean",
      path: "worktrees/wt-mock-clean",
      state: "leftover",
      run_id: "run-bg-1",
      created_at_ms: 1_700_000_000_000,
      age_ms: 10 * WT_DAY_MS,
      exists: true,
      size_bytes: 12_345_678,
      size_partial: false,
      target_skipped: true,
      in_use: false,
      git: {
        head_sha: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
        dirty: false,
        changed_files: 0,
        untracked_files: 0,
        unmerged_commits: 0,
        unmerged_subjects: [],
      },
    },
    {
      worktree_id: "wt-mock-ahead",
      path: "worktrees/wt-mock-ahead",
      state: "leftover",
      created_at_ms: 1_700_000_000_000,
      age_ms: 12 * WT_DAY_MS,
      exists: true,
      size_bytes: 2_400_000,
      size_partial: false,
      target_skipped: false,
      in_use: false,
      git: {
        head_sha: "b2c3d4e5f60718293a4b5c6d7e8f9012345678901",
        dirty: false,
        changed_files: 0,
        untracked_files: 0,
        unmerged_commits: 2,
        unmerged_subjects: ["feat: thêm API", "fix: sửa kiểm thử"],
      },
    },
    {
      worktree_id: "wt-mock-dirty",
      path: "worktrees/wt-mock-dirty",
      state: "leftover",
      created_at_ms: 1_700_000_000_000,
      age_ms: 9 * WT_DAY_MS,
      exists: true,
      size_bytes: 1_000_000,
      size_partial: false,
      target_skipped: false,
      in_use: false,
      git: {
        head_sha: "c3d4e5f60718293a4b5c6d7e8f90123456789012",
        dirty: true,
        changed_files: 1,
        untracked_files: 1,
        unmerged_commits: 0,
        unmerged_subjects: [],
      },
    },
    {
      worktree_id: "wt-mock-active",
      path: "worktrees/wt-mock-active",
      state: "leftover",
      orch_run_id: "run-mock-1",
      orch_dispatch_id: "disp-mock-2",
      orch_task_id: "task-mock-2",
      created_at_ms: 1_700_000_000_000,
      age_ms: 8 * WT_DAY_MS,
      exists: true,
      size_bytes: 800_000,
      size_partial: false,
      target_skipped: false,
      in_use: true,
      git: {
        head_sha: "d4e5f60718293a4b5c6d7e8f901234567890123",
        dirty: false,
        changed_files: 0,
        untracked_files: 0,
        unmerged_commits: 0,
        unmerged_subjects: [],
      },
    },
    {
      worktree_id: "wt-mock-gone",
      path: "worktrees/wt-mock-gone",
      state: "discarded",
      created_at_ms: 1_700_000_000_000,
      age_ms: 15 * WT_DAY_MS,
      exists: false,
      size_bytes: 0,
      size_partial: false,
      target_skipped: false,
      in_use: false,
    },
  ];
  let mockWorktreePreview:
    | { token: string; eligible: string[]; includeDirty: boolean }
    | undefined;
  let mockWorktreeCounter = 0;

  const handlers: {
    [M in Method]?: (
      params: MethodTypes[M]["params"],
    ) => MethodTypes[M]["result"] | Promise<MethodTypes[M]["result"]>;
  } = {
    "schedule/list": ({ workspace_id }) => ({
      schedules: structuredClone([...schedules.values()].filter((schedule) =>
        !workspace_id || schedule.workspace_id === workspace_id)),
    }),
    "schedule/upsert": ({ schedule }) => {
      workspaceById(schedule.workspace_id);
      if (schedule.id) scheduleById(schedule.id);
      const eligible = listAcp();
      const invalidAgent = schedule.delegate_agents?.find((id) => !eligible.some((agent) =>
        agent.id === id && agent.enabled && agent.probed));
      if (invalidAgent) throw mockError("Agent ACP chưa đủ điều kiện ủy thác", { code: "acp_not_probed", agent_id: invalidAgent });
      const now = Date.now();
      const id = schedule.id ?? `mock-schedule-${++nextSchedule}`;
      const saved = structuredClone({ ...schedule, id, updated_at_ms: now, created_at_ms: schedules.get(id)?.created_at_ms ?? now });
      schedules.set(id, saved);
      notifySchedule(id);
      return { schedule: structuredClone(saved) };
    },
    "schedule/pause": ({ schedule_id, paused }) => {
      scheduleById(schedule_id).paused = paused;
      notifySchedule(schedule_id);
      return { schedule_id, paused };
    },
    "schedule/remove": ({ schedule_id }) => {
      scheduleById(schedule_id);
      schedules.delete(schedule_id);
      for (const run of runs.values()) if (run.schedule_id === schedule_id && activeRun(run)) cancelRun(run);
      notifySchedule(schedule_id);
      return { schedule_id };
    },
    "schedule/run_now": ({ schedule_id }) => {
      const schedule = scheduleById(schedule_id);
      const active = [...runs.values()].find((run) => run.schedule_id === schedule_id && activeRun(run));
      if (active) throw conflict(active);
      return recordRun({
        id: `mock-run-${++nextRun}`, schedule_id, workspace_id: schedule.workspace_id,
        prompt: schedule.prompt, mode: schedule.mode ?? "normal", isolation: schedule.isolation ?? "worktree",
        model_ref: schedule.model_ref, delegate_agents: schedule.delegate_agents, mcp_servers: schedule.mcp_servers,
        due_at_ms: Date.now(), state: "queued", attempt: 1, catch_up: false, merge_state: "none",
        spent_usd: "0", tokens_used: 0, turns_used: 0,
      }, "queued");
    },
    "run/list": ({ schedule_id, workspace_id, state: runState, limit = 50 }) => ({
      runs: structuredClone([...runs.values()].reverse().filter((run) =>
        (!schedule_id || run.schedule_id === schedule_id) && (!workspace_id || run.workspace_id === workspace_id)
        && (!runState || run.state === runState)).slice(0, Math.min(200, Math.max(1, limit)))),
    }),
    "run/get": ({ run_id }) => ({ run: structuredClone(runById(run_id)) }),
    "run/cancel": ({ run_id }) => {
      const run = runById(run_id);
      if (!activeRun(run) && run.state !== "interrupted") throw conflict(run);
      return cancelRun(run);
    },
    "run/retry": ({ run_id }) => {
      const run = runById(run_id);
      if (run.state !== "failed" && run.state !== "interrupted") throw conflict(run);
      return requeueRun(run);
    },
    "approvals/list": ({ workspace_id }) => ({
      approvals: [
        ...pendingRuns().flatMap((run) => run.pending_approval && (!workspace_id || run.workspace_id === workspace_id)
          ? [{ ...run.pending_approval, run_id: run.id, schedule_id: run.schedule_id, since_at_ms: run.finished_at_ms ?? run.due_at_ms }]
          : []),
        ...state.orchApprovals.map((entry) => structuredClone(entry)),
      ],
    }),
    "approvals/decide": ({ run_id, action_key, decision, dispatch_id }) => {
      const index = state.orchApprovals.findIndex(
        (entry) =>
          entry.run_id === run_id &&
          entry.action_key === action_key &&
          (dispatch_id === undefined || entry.dispatch_id === dispatch_id),
      );
      if (index !== -1) {
        state.orchApprovals.splice(index, 1);
        notify(state, {
          method: "approvals/changed",
          params: { pending_count: pendingRuns().length + state.orchApprovals.length },
        });
        return { run_id, state: "running" as const };
      }
      const run = runById(run_id);
      if (run.state !== "needs_approval" || run.pending_approval?.action_key !== action_key) throw conflict(run);
      return decision === "deny" ? cancelRun(run) : requeueRun(run);
    },
    "look_around/list": () => ({ reports: structuredClone(state.lookAroundReports) }),
    "look_around/run_now": () => {
      state.lookAroundCounter += 1;
      const report: LookAroundReport = {
        id: `lar-mock-${state.lookAroundCounter}`,
        created_ms: Date.now(),
        trigger_kind: "manual",
        status: "ok",
        summary: "Đã xem nhanh trạng thái hiện tại.",
        suggestions: [
          {
            title: "Kiểm tra hàng chờ",
            detail: "Có việc đang chờ bạn xử lý trong hộp Cần bạn.",
          },
        ],
        input_counts: {
          runs: state.orchRuns.size,
          gates: state.orchGates.size,
          pr: 0,
          ci: 0,
        },
      };
      state.lookAroundReports.unshift(report);
      emitHostUpdate(state, { type: "look_around_changed", report_id: report.id });
      return { report: structuredClone(report) };
    },
    "look_around/dismiss": ({ report_id }) => {
      const report = state.lookAroundReports.find((item) => item.id === report_id);
      if (!report) throw mockError("Không tìm thấy báo cáo Look around", { code: "not_found" });
      if (report.dismissed_ms === undefined) report.dismissed_ms = Date.now();
      emitHostUpdate(state, { type: "look_around_changed", report_id });
      return { report_id, dismissed_ms: report.dismissed_ms };
    },
    "memory/upkeep/list": ({ scope, workspace_id, limit }) => {
      const reports = state.memoryUpkeepReports.filter(
        (report) =>
          (!scope || report.scope === scope) &&
          (!workspace_id || report.workspace_id === workspace_id),
      );
      return { reports: structuredClone(reports.slice(0, limit ?? 20)) };
    },
    "memory/upkeep/run": ({ scope, workspace_id }) => {
      if (scope === "workspace" && !workspace_id) {
        throw mockError("Thiếu workspace_id", { code: "invalid_params" });
      }
      state.upkeepCounter += 1;
      const report: MemoryUpkeepReport = {
        id: `mur-mock-${state.upkeepCounter}`,
        created_ms: Date.now(),
        scope,
        ...(workspace_id ? { workspace_id } : {}),
        status: "no_changes",
        summary: "Không có thay đổi.",
        diff: [],
        skipped: [],
        undone: false,
      };
      state.memoryUpkeepReports.unshift(report);
      return { report: structuredClone(report) };
    },
    "company/org/get": () => ({
      departments: [],
      employees: [structuredClone(MOCK_EMPLOYEE)],
      goals: [],
      projects: [],
    }),
    "company/employee/doc/get": ({ employee_id, kind }) => {
      if (employee_id !== MOCK_EMPLOYEE.id) {
        throw mockError("Không tìm thấy nhân viên", { code: "not_found" });
      }
      const doc = state.employeeDocs.get(employee_id);
      if (!doc) throw mockError("Không tìm thấy tài liệu", { code: "not_found" });
      return {
        employee_id,
        kind,
        content: doc[kind],
        updated_ms: doc.updated_ms,
        max_bytes: kind === "soul" ? 2048 : 4096,
      };
    },
    "company/employee/doc/update": ({ employee_id, kind, content, expected_updated_ms }) => {
      const doc = state.employeeDocs.get(employee_id);
      if (employee_id !== MOCK_EMPLOYEE.id || !doc) {
        throw mockError("Không tìm thấy nhân viên", { code: "not_found" });
      }
      const maxBytes = kind === "soul" ? 2048 : 4096;
      if (new TextEncoder().encode(content).length > maxBytes) {
        throw mockError("Nội dung vượt quá giới hạn byte", { code: "invalid_params" });
      }
      if (expected_updated_ms !== undefined && expected_updated_ms !== doc.updated_ms) {
        throw mockError("Tài liệu đã được thay đổi", { code: "lifecycle_conflict" });
      }
      const next = content.replace(/\r\n/g, "\n");
      doc[kind] = next;
      doc.updated_ms = Math.max(Date.now(), doc.updated_ms + 1);
      return {
        employee_id,
        kind,
        content: next,
        updated_ms: doc.updated_ms,
        max_bytes: maxBytes,
      };
    },
    "manager/summary": () => {
      const counts_by_state: ManagerSummaryResult["counts_by_state"] = {};
      for (const run of runs.values()) counts_by_state[run.state] = (counts_by_state[run.state] ?? 0) + 1;
      return { counts_by_state };
    },
    "background/set_enabled": ({ enabled }) => {
      state.settings.background = { ...state.settings.background, enabled };
      return { enabled };
    },
    "acp/registry": () => ({ agents: [], stale: false }),
    "acp/agents/list": () => ({ agents: listAcp() }),
    "acp/agents/probe": ({ agent_id }) => {
      const config = acpConfigs().get(agent_id);
      if (!config) return { agent_id, reachable: false, capabilities: [], error: "Không tìm thấy agent ACP" };
      probedAgents.set(agent_id, acpSignature(config));
      return { agent_id, reachable: true, protocol_version: 1, capabilities: [] };
    },

    "orch/run.list": () => ({
      runs: [...state.orchRuns.values()]
        .sort((left, right) => left.created_ms - right.created_ms)
        .map((run) => structuredClone(run)),
    }),
    "orch/run.get": ({ run_id }) => ({
      run: structuredClone(orchRun(run_id)),
      tasks: [...state.orchTasks.values()]
        .filter((task) => task.run_id === run_id)
        .sort((left, right) => left.created_ms - right.created_ms)
        .map((task) => structuredClone(task)),
      dispatches: orchDispatchesOf(run_id).map((dispatch) => structuredClone(dispatch)),
      gates: [...state.orchGates.values()]
        .filter((gate) => gate.run_id === run_id)
        .map((gate) => structuredClone(gate)),
    }),
    "orch/task.list": ({ run_id, state: taskState }) => {
      orchRun(run_id);
      return {
        tasks: [...state.orchTasks.values()]
          .filter(
            (task) =>
              task.run_id === run_id &&
              (taskState === undefined || task.state === taskState),
          )
          .sort((left, right) => left.created_ms - right.created_ms)
          .map((task) => structuredClone(task)),
      };
    },
    "orch/worker.stop": ({ dispatch_id }) => {
      const dispatch = state.orchDispatches.get(dispatch_id);
      if (!dispatch) throw mockError("Không tìm thấy dispatch", { code: "not_found" });
      if (!["completed", "failed", "circuit_broken"].includes(dispatch.state)) {
        settleOrchDispatch(dispatch, "stopped", "stopped");
      }
      return { dispatch: structuredClone(dispatch) };
    },
    "orch/worker.abandon": ({ dispatch_id }) => {
      const dispatch = state.orchDispatches.get(dispatch_id);
      if (!dispatch) throw mockError("Không tìm thấy dispatch", { code: "not_found" });
      if (dispatch.worker.state === "start_unknown" || dispatch.worker.state === "stop_unknown") {
        settleOrchDispatch(dispatch, "abandoned", "worker abandoned");
      }
      return { dispatch: structuredClone(dispatch) };
    },
    "orch/worker.retry": ({ dispatch_id }) => {
      const previous = state.orchDispatches.get(dispatch_id);
      if (!previous) throw mockError("Không tìm thấy dispatch", { code: "not_found" });
      const task = state.orchTasks.get(previous.task_id);
      const current = orchDispatchesOf(previous.run_id)
        .filter((dispatch) => dispatch.task_id === previous.task_id)
        .at(-1);
      if (
        !task ||
        current?.id !== previous.id ||
        previous.state !== "failed" ||
        task.state !== "ready"
      ) {
        throw mockError("Dispatch chưa thể thử lại", { code: "lifecycle_conflict" });
      }
      state.orchCounter += 1;
      const now = Date.now();
      const next: OrchDispatch = {
        id: `disp-mock-retry-${state.orchCounter}`,
        run_id: previous.run_id,
        task_id: previous.task_id,
        retry_of: previous.id,
        state: "pending",
        worker: {
          agent: previous.worker.agent,
          ...(previous.worker.model_ref ? { model_ref: previous.worker.model_ref } : {}),
          ...(previous.worker.effort ? { effort: previous.worker.effort } : {}),
          isolation: previous.worker.isolation,
          ...(previous.worker.worktree_id ? { worktree_id: previous.worker.worktree_id } : {}),
          state: "starting",
        },
        depth: previous.depth,
        files_modified: [],
        created_ms: now,
        updated_ms: now,
      };
      state.orchDispatches.set(next.id, next);
      task.state = "dispatched";
      task.attempt += 1;
      task.updated_ms = now;
      emitOrch(next.run_id, { type: "dispatch_upserted", dispatch: structuredClone(next) });
      emitOrch(next.run_id, { type: "task_upserted", task: structuredClone(task) });
      return { dispatch: structuredClone(next) };
    },
    "orch/gate.resolve": ({ gate_id, resolution }) => {
      const gate = state.orchGates.get(gate_id);
      if (!gate) throw mockError("Không tìm thấy quyết định", { code: "not_found" });
      if (gate.state === "resolved") {
        if (gate.resolution !== resolution) {
          throw mockError("Quyết định đã có đáp án khác", { code: "answer_conflict" }, -32034);
        }
        return { gate: structuredClone(gate) };
      }
      if (gate.state === "timeout") {
        throw mockError("Quyết định đã hết hạn", { code: "lifecycle_conflict" }, -32031);
      }
      if (gate.options.length > 0 && !gate.options.includes(resolution)) {
        throw mockError("Đáp án không hợp lệ", { code: "invalid_params" });
      }
      const now = Date.now();
      gate.state = "resolved";
      gate.resolution = resolution;
      gate.resolved_ms = now;
      emitOrch(gate.run_id, { type: "gate_upserted", gate: structuredClone(gate) });
      const task = state.orchTasks.get(gate.task_id);
      if (task && task.state === "blocked") {
        task.state = "ready";
        task.updated_ms = now;
        emitOrch(gate.run_id, { type: "task_upserted", task: structuredClone(task) });
      }
      return { gate: structuredClone(gate) };
    },
    "orch/message.reply": ({ message_id, body, decision }) => {
      const original = state.orchMessages.get(message_id);
      if (!original) throw mockError("Không tìm thấy thư", { code: "not_found" });
      if (body.trim().length === 0) {
        throw mockError("Thiếu nội dung trả lời", { code: "invalid_params" }, -32001);
      }
      const isHostApproval = original.kind === "approval" && original.from === "system";
      if (isHostApproval && decision === undefined) {
        throw mockError(
          "Thư phê duyệt cần trường decision",
          { code: "invalid_params" },
          -32001,
        );
      }
      if (!isHostApproval && decision !== undefined) {
        throw mockError(
          "decision chỉ dùng cho thư phê duyệt",
          { code: "invalid_params" },
          -32001,
        );
      }
      const root = original.thread_id ?? original.id;
      const existing = [...state.orchMessages.values()].find(
        (message) => message.kind === "answer" && message.thread_id === root,
      );
      if (existing) {
        throw mockError("Thư đã được trả lời", { code: "answer_conflict" }, -32034);
      }
      let answerBody = body;
      if (isHostApproval) {
        const field = (name: string) => {
          const prefix = `${name}: `;
          const line = original.body.split("\n").find((item) => item.startsWith(prefix));
          return line ? line.slice(prefix.length).trim() : "";
        };
        const category = field("category") || "permission";
        const action = field("action") || category;
        answerBody =
          decision === "allow"
            ? `Approval granted (${category}): ${action}. Approved by human. Reason: ${body}. Retry the action now.`
            : `Approval denied (${category}): ${action}. Reason: ${body}.`;
      }
      state.orchCounter += 1;
      const answer: OrchMessage = {
        id: `msg-mock-answer-${state.orchCounter}`,
        run_id: original.run_id,
        ...(original.dispatch_id ? { dispatch_id: original.dispatch_id } : {}),
        kind: "answer",
        from: "human",
        to: original.dispatch_id
          ? `dispatch:${original.dispatch_id}`
          : `run:${original.run_id}`,
        subject: `Re: ${original.subject}`,
        body: answerBody,
        thread_id: root,
        created_ms: Date.now(),
      };
      state.orchMessages.set(answer.id, answer);
      if (isHostApproval && original.dispatch_id) {
        const dispatchId = original.dispatch_id;
        state.orchApprovals = state.orchApprovals.filter(
          (entry) => !(entry.run_id === original.run_id && entry.dispatch_id === dispatchId),
        );
      }
      emitOrch(answer.run_id, { type: "message_added", message: structuredClone(answer) });
      notify(state, { method: "approvals/changed", params: { pending_count: pendingRuns().length + state.orchApprovals.length } });
      return { message: structuredClone(answer) };
    },
    "orch/message.list": ({ run_id, unread_only }) => {
      orchRun(run_id);
      return {
        messages: [...state.orchMessages.values()]
          .filter(
            (message) =>
              message.run_id === run_id &&
              (!unread_only || message.delivered_ms === undefined),
          )
          .map((message) => structuredClone(message)),
      };
    },
    "orch/trigger.list": () => ({
      triggers: [...state.orchTriggers.values()]
        .sort((left, right) => left.created_ms - right.created_ms)
        .map((trigger) => structuredClone(trigger)),
      states: [...state.orchTriggers.keys()]
        .sort()
        .map((id) =>
          structuredClone(
            state.orchTriggerStates.get(id) ?? {
              trigger_id: id,
              consecutive_failures: 0,
              auth_required: false,
              runs_created: 0,
            },
          ),
        ),
    }),
    "orch/trigger.upsert": ({ trigger, webhook_secret }) => {
      const externalEnabled =
        state.settings.orchestration?.external_workers_enabled ?? true;
      const actors = validateMockTriggerInput(trigger, externalEnabled);
      const now = Date.now();
      const id = trigger.id ?? `trg_mock_${state.orchTriggers.size + 1}`;
      const existing = state.orchTriggers.get(id);
      if (trigger.kind === "webhook") {
        if (webhook_secret !== undefined) {
          if (!mockValidWebhookSecret(webhook_secret)) {
            mockInvalid("webhook secret phải dài 16..=256 ký tự ASCII in được");
          }
        } else if (existing?.has_secret !== true) {
          mockInvalid("trigger webhook cần webhook_secret (16..=256 ký tự ASCII in được)");
        }
      } else if (webhook_secret !== undefined) {
        mockInvalid("webhook_secret chỉ dùng cho trigger webhook");
      }
      const hasSecret =
        trigger.kind === "webhook" &&
        (webhook_secret !== undefined || existing?.has_secret === true);
      const saved: OrchTrigger = {
        ...structuredClone(trigger),
        id,
        name: trigger.name.trim(),
        allowed_actors: actors,
        enabled: trigger.enabled ?? true,
        has_secret: hasSecret,
        created_ms: existing?.created_ms ?? now,
        updated_ms: now,
      };
      state.orchTriggers.set(id, saved);
      const previous = state.orchTriggerStates.get(id);
      const nextState: OrchTriggerState = {
        trigger_id: id,
        etag: previous?.etag,
        cursor: previous?.cursor,
        last_poll_at_ms: previous?.last_poll_at_ms,
        next_poll_at_ms: now,
        runs_created: previous?.runs_created ?? 0,
        consecutive_failures: 0,
        auth_required: false,
      };
      state.orchTriggerStates.set(id, nextState);
      return { trigger: structuredClone(saved), state: structuredClone(nextState) };
    },
    "orch/trigger.remove": ({ trigger_id }) => {
      const removed = state.orchTriggers.delete(trigger_id);
      state.orchTriggerStates.delete(trigger_id);
      return { removed };
    },
    "orch/trigger.poll": ({ trigger_id }) => {
      if (!state.orchTriggers.has(trigger_id)) {
        throw mockError("Không tìm thấy trigger", { code: "not_found" });
      }
      const current = state.orchTriggerStates.get(trigger_id);
      state.orchTriggerStates.set(trigger_id, {
        ...(current ?? {
          trigger_id,
          consecutive_failures: 0,
          auth_required: false,
          runs_created: 0,
        }),
        trigger_id,
        last_poll_at_ms: Date.now(),
        next_poll_at_ms: Date.now() + 60_000,
      });
      return { status: "not_modified", events: 0, runs_created: 0 };
    },
    "orch/attention.list": () => ({
      items: [...state.orchAttentionItems.values()]
        .sort(
          (left, right) =>
            right.created_ms - left.created_ms || right.id.localeCompare(left.id),
        )
        .map((item) => structuredClone(item)),
    }),
    "orch/attention.dismiss": ({ item_id }) => {
      const item = state.orchAttentionItems.get(item_id);
      if (!item) {
        throw mockError("Không tìm thấy mục cần xử lý", { code: "not_found" });
      }
      if (item.dismissed_ms === undefined) {
        item.dismissed_ms = Date.now();
      }
      return { item_id, dismissed_ms: item.dismissed_ms };
    },

    "worktree/list": () => ({
      worktrees: structuredClone(mockWorktrees),
      generated_at_ms: Date.now(),
    }),
    "worktree/cleanup_preview": (params) => {
      const days = params.older_than_days ?? 0;
      const states: WorktreeState[] = params.states ?? ["leftover", "discarded"];
      const includeDirty = params.include_dirty ?? false;
      const entries: WorktreeCleanupEntry[] = [];
      const eligibleIds: string[] = [];
      let total = 0;
      for (const item of mockWorktrees) {
        if (!states.includes(item.state)) continue;
        if (days > 0 && item.age_ms <= days * WT_DAY_MS) continue;
        let keep: string | undefined;
        if (item.in_use) keep = "in_use";
        else if (item.exists && !item.git) keep = "git_unknown";
        else if (item.exists && item.git && item.git.unmerged_commits > 0) {
          keep = "unmerged_commits";
        } else if (item.exists && item.git?.dirty && !includeDirty) keep = "dirty";
        const eligible = keep === undefined;
        if (eligible) {
          eligibleIds.push(item.worktree_id);
          total += item.size_bytes;
        }
        entries.push({
          worktree_id: item.worktree_id,
          path: item.path,
          state: item.state,
          age_ms: item.age_ms,
          size_bytes: item.size_bytes,
          size_partial: item.size_partial,
          target_skipped: item.target_skipped,
          exists: item.exists,
          in_use: item.in_use,
          ...(item.workspace_id ? { workspace_id: item.workspace_id } : {}),
          ...(item.run_id ? { run_id: item.run_id } : {}),
          ...(item.orch_run_id ? { orch_run_id: item.orch_run_id } : {}),
          ...(item.orch_dispatch_id ? { orch_dispatch_id: item.orch_dispatch_id } : {}),
          ...(item.orch_task_id ? { orch_task_id: item.orch_task_id } : {}),
          ...(item.git ? { git: item.git } : {}),
          eligible,
          ...(keep ? { keep_reason: keep } : {}),
        });
      }
      mockWorktreeCounter += 1;
      const token = `wt-preview-${mockWorktreeCounter}`;
      mockWorktreePreview = { token, eligible: eligibleIds, includeDirty };
      return {
        preview_token: token,
        generated_at_ms: Date.now(),
        rules: {
          older_than_days: days,
          states,
          ...(params.workspace_id ? { workspace_id: params.workspace_id } : {}),
          include_dirty: includeDirty,
        },
        entries,
        eligible_ids: eligibleIds,
        total_eligible_bytes: total,
      };
    },
    "worktree/cleanup_apply": (params) => {
      const preview = mockWorktreePreview;
      if (!preview || preview.token !== params.preview_token) {
        throw mockError("Phiên xem trước không hợp lệ", { code: "lifecycle_conflict" }, -32031);
      }
      if (
        params.worktree_ids.length === 0 ||
        params.worktree_ids.some((id) => !preview.eligible.includes(id))
      ) {
        throw mockError("Danh sách worktree không hợp lệ", { code: "invalid_params" });
      }
      mockWorktreePreview = undefined;
      const deleted: string[] = [];
      const kept: {
        worktree_id: string;
        reason: string;
        head_sha?: string;
        unmerged_commits?: number;
        unmerged_subjects?: string[];
      }[] = [];
      for (const id of params.worktree_ids) {
        const index = mockWorktrees.findIndex((item) => item.worktree_id === id);
        if (index === -1) {
          kept.push({ worktree_id: id, reason: "not_found" });
          continue;
        }
        const item = mockWorktrees[index]!;
        const git = item.git;
        if (git && git.unmerged_commits > 0) {
          kept.push({
            worktree_id: id,
            reason: "unmerged_commits",
            head_sha: git.head_sha,
            unmerged_commits: git.unmerged_commits,
            unmerged_subjects: git.unmerged_subjects,
          });
          continue;
        }
        if (git?.dirty && !preview.includeDirty) {
          kept.push({ worktree_id: id, reason: "dirty", head_sha: git.head_sha });
          continue;
        }
        mockWorktrees.splice(index, 1);
        deleted.push(id);
      }
      return { applied_at_ms: Date.now(), deleted, kept, failed: [] };
    },

    "host/status": () => ({
      version: "0.1.0-mock",
      profile: "dev",
      recovery: { phase: "idle", done: 0, total: 0 },
      index: { state: "ready", progress: 100 },
    }),

    "workspace/open": (params) => {
      const normalized = params.path.trim();
      if (normalized.length === 0) throw mockError("Đường dẫn rỗng", { code: "invalid_params" });
      let workspace = [...state.workspaces.values()].find(
        (candidate) => candidate.root.toLowerCase() === normalized.toLowerCase(),
      );
      if (!workspace) workspace = createWorkspace(state, normalized);
      workspace.isOpen = true;
      workspace.openedMs = Date.now() + (state.opening += 1);
      return workspaceSummary(workspace) as MethodTypes["workspace/open"]["result"];
    },

    "workspace/list": () => ({
      workspaces: [...state.workspaces.values()]
        .sort((left, right) => right.openedMs - left.openedMs)
        .map(workspaceSummary),
    }),

    "workspace/close": (params) => {
      workspaceById(params.workspace_id).isOpen = false;
      return {};
    },

    "workspace/set_storage": (params) => {
      workspaceById(params.workspace_id).storageMode = params.mode;
      return {};
    },

    "fs/tree": (params): FsTreeResult => {
      const workspace = workspaceById(params.workspace_id);
      return { entries: treeFor(workspace, params.path, Number(params.depth)) };
    },

    "fs/read": (params) => {
      const workspace = workspaceById(params.workspace_id);
      return readFile(state, workspace, params.path);
    },

    "fs/write": (params) => {
      const workspace = workspaceById(params.workspace_id);
      if (workspace.lockedBy) {
        throw mockError("Workspace đang có lượt agent chạy", {
          code: "workspace_busy",
          turn_id: workspace.lockedBy,
        });
      }
      const current = workspace.files.get(params.path);
      if (!current) throw mockError(`Không tìm thấy tệp ${params.path}`, { code: "not_found" });
      if (current.version.sha256 !== params.base_version.sha256) {
        throw mockError("Tệp đã thay đổi trên đĩa", {
          code: "conflict",
          path: params.path,
          expected: params.base_version,
          actual: current.version,
        });
      }
      workspace.files.set(params.path, {
        content: params.content,
        version: versionFor(state, params.content),
      });
      const changesetId = `cs-user-${state.changesets.size + 1}`;
      setTimeout(() => {
        emitWorkspace(state, workspace, {
          type: "files_changed",
          paths: [params.path],
          source: "user",
        });
      }, 0);
      return { changeset_id: changesetId };
    },

    "session/new": (params) => {
      workspaceById(params.workspace_id);
      state.sessionCounter += 1;
      const sessionId = `sess-mock-${state.sessionCounter}`;
      const execution = params.execution ?? state.settings.default_execution ?? "vm";
      const sharedVm =
        execution === "vm" && (state.settings.agent_vm?.shared_sessions ?? true);
      state.sessions.set(sessionId, {
        sessionId,
        workspaceId: params.workspace_id,
        ...(params.title === undefined ? {} : { title: params.title }),
        modelRef: params.model_ref,
        updatedMs: Date.now(),
        events: [],
        nextSeq: 1,
        execution,
        ...(sharedVm ? { sharedVm: true } : {}),
        ...(execution === "vm" && params.vm
          ? {
              vmProcessors: Number(params.vm.processors),
              vmRamMib: Number(params.vm.ram_mib),
              ...(params.vm.ram_max_mib === undefined
                ? {}
                : { vmRamMaxMib: Number(params.vm.ram_max_mib) }),
              vmMemoryMib: Number(params.vm.ram_mib),
              vmRootWorkload: params.vm.root_workload ?? true,
              vmOnlineVcpu: Number(params.vm.processors),
              vmAutoscaleCpu: true,
              vmAutoscaleMemory: true,
              vmGui: params.vm.gui ?? false,
              vmNetwork: params.vm.network ?? "default",
            }
          : {}),
      });
      return { session_id: sessionId, execution };
    },

    "session/list": (params) => {
      const workspace = workspaceById(params.workspace_id);
      const limit =
        params.limit === undefined ? undefined : Math.max(1, Number(params.limit));
      return {
        sessions: sumWorkspace(state, workspace, params.query, limit),
      };
    },

    "session/load": (params): SessionLoadResult => {
      const session = sessionById(params.session_id);
      const limit = Math.min(500, Math.max(1, Number(params.limit ?? 500)));
      if (params.after_seq !== undefined) {
        const after = Number(params.after_seq);
        const remaining = session.events.filter((item) => item.seq > after);
        const items = remaining.slice(0, limit);
        return {
          items,
          ...(remaining.length > limit && items.length > 0
            ? { next_after_seq: items[items.length - 1]?.seq }
            : {}),
          has_more_before:
            items.length > 0 &&
            session.events.some((item) => item.seq < (items[0]?.seq ?? 0)),
        };
      }
      if (params.before_seq !== undefined) {
        const before = Number(params.before_seq);
        const candidates = session.events.filter((item) => item.seq < before);
        const items = candidates.slice(Math.max(0, candidates.length - limit));
        return {
          items,
          has_more_before: candidates.length > items.length,
        };
      }
      const items = session.events.slice(Math.max(0, session.events.length - limit));
      return {
        items,
        has_more_before: session.events.length > items.length,
        ...(session.sharedVm ? { shared_vm: true } : {}),
      };
    },

    "session/prompt": (params) => {
      const session = sessionById(params.session_id);
      const workspace = workspaceById(session.workspaceId);
      if (workspace.lockedBy) {
        throw mockError("Workspace đang có lượt agent chạy", {
          code: "workspace_busy",
          turn_id: workspace.lockedBy,
        });
      }
      const turnId = nextTurnId(state);
      session.activeTurnId = turnId;
      startStream(state, session, turnId, params.content);
      return { turn_id: turnId };
    },

    "session/cancel": (params) => {
      const session = sessionById(params.session_id);
      const stream = state.streams.get(session.sessionId);
      const turnId = session.activeTurnId;
      if (stream) {
        stream.cancelled = true;
        if (stream.timer !== null) clearTimeout(stream.timer);
        state.streams.delete(session.sessionId);
      }
      const expired = expirePermissionsForSession(state, session.sessionId);
      for (const request of expired) {
        emitSession(state, session, {
          type: "permission_resolved",
          request_id: request.request_id,
          decision: "deny",
          by: "cancel",
        });
      }
      if (turnId) {
        session.activeTurnId = undefined;
        emitSession(state, session, {
          type: "turn_completed",
          turn_id: turnId,
          state: "cancelled",
          stop_reason: "cancelled",
        });
        finishStream(state, {
          sessionId: session.sessionId,
          turnId,
          queue: [],
          timer: null,
          cancelled: true,
        });
      }
      return {};
    },

    "session/set_model": (params) => {
      const session = sessionById(params.session_id);
      session.modelRef = params.model_ref;
      emitSession(state, session, {
        type: "model_changed",
        model_ref: params.model_ref,
        effective: "next_call",
      });
      return {};
    },

    "session/resume": (params) => {
      const session = sessionById(params.session_id);
      let interrupted: { turn_id: string } | null = null;
      for (const item of session.events) {
        if (item.update.type === "turn_completed") {
          interrupted =
            item.update.state === "interrupted" ? { turn_id: item.update.turn_id } : null;
        }
      }
      if (!interrupted || interrupted.turn_id !== params.interrupted_turn_id) {
        throw mockError("Lượt gián đoạn không còn hiệu lực", { code: "invalid_params" });
      }
      const turnId = nextTurnId(state);
      session.activeTurnId = turnId;
      startResumeStream(state, session, turnId, params.interrupted_turn_id);
      return { turn_id: turnId };
    },

    "session/compact": (params) => {
      const session = sessionById(params.session_id);
      emitSession(state, session, { type: "compaction_started", tokens_before: 42_000 });
      emitSession(state, session, {
        type: "compaction_completed",
        item_id: "item-compact",
        tokens_before: 42_000,
        tokens_after: 12_000,
      });
      return {};
    },

    "session/delete": (params) => {
      const session = sessionById(params.session_id);
      const stream = state.streams.get(session.sessionId);
      if (stream) {
        stream.cancelled = true;
        if (stream.timer !== null) clearTimeout(stream.timer);
        state.streams.delete(session.sessionId);
      }
      expirePermissionsForSession(state, session.sessionId);
      state.sessions.delete(params.session_id);
      return {};
    },

    "session/rename": (params) => {
      const session = sessionById(params.session_id);
      session.title = params.title;
      return {};
    },

    "permission/respond": (params) => {
      if (state.expiredPermissions.has(params.request_id)) {
        throw mockError("Yêu cầu quyền đã hết hạn", { code: "approval_expired" });
      }
      const pending = state.pendingPermissions.get(params.request_id);
      if (!pending || pending.request.approval_token !== params.approval_token) {
        throw mockError("Token duyệt không hợp lệ", { code: "approval_invalid" });
      }
      const session = sessionById(pending.sessionId);
      if (pending.stream.cancelled || session.activeTurnId !== pending.turnId) {
        state.pendingPermissions.delete(params.request_id);
        state.expiredPermissions.add(params.request_id);
        throw mockError("Yêu cầu quyền đã hết hạn", { code: "approval_expired" });
      }
      state.pendingPermissions.delete(params.request_id);
      emitSession(state, session, {
        type: "permission_resolved",
        request_id: params.request_id,
        decision: params.decision,
        by: "user",
      });
      const browserRun = [...state.browserRuns.values()].find(
        (run) => run.sessionId === pending.sessionId && run.state === "waiting_owner",
      );
      if (browserRun) {
        browserRun.state = "running";
        emitBrowserUpdate(state, browserRun);
      }
      if (params.decision === "deny") {
        pending.stream.queue = [
          {
            type: "tool_call_update",
            tool_call_id: pending.request.tool_call_id,
            status: "denied",
            output_preview: "Người dùng từ chối chạy lệnh.",
          },
          {
            type: "turn_completed",
            turn_id: pending.turnId,
            state: "completed",
            stop_reason: "permission_denied",
          },
        ];
      }
      scheduleStream(state, pending.stream);
      return {};
    },

    "git/status": ({ workspace_id }) => {
      const workspace = workspaceById(workspace_id);
      return {
        workspace_id,
        is_repo: true,
        root: workspace.root,
        branch: "main",
        detached: false,
        head_sha: "0000000",
        ahead: 0,
        behind: 0,
        staged: [],
        unstaged: [],
        untracked: [],
        conflicts: [],
      };
    },
    "git/commit": ({ message }) => ({
      ok: false,
      message,
      output: "Mock host: chưa cấu hình hook thật cho Git.",
      output_truncated: false,
      hook_failed: false,
      staged_files: [],
      failure_saved: false,
    }),
    "git/push": ({ mode }) => ({
      ok: false,
      rejected: true,
      mode: mode ?? "normal",
      output: "Mock host: [rejected] non-fast-forward (fetch first)",
      output_truncated: false,
    }),
    "git/continue": () => ({
      ok: false,
      completed: true,
      conflicts: [],
      output: "Mock host: không có thao tác đang dừng.",
      output_truncated: false,
    }),
    "git/generate_commit": () => ({
      message: "chore: mock commit message",
      prompt: "mock prompt",
      model_ref: MODEL_REF,
      warnings: [],
    }),
    "git/generate_pr": ({ current_title, current_body }) => ({
      title: current_title || "Mock pull request",
      body: current_body || "Mock pull request body",
      prompt: "mock prompt",
      model_ref: MODEL_REF,
      warnings: [],
    }),
    "git/fix_commit_failure": () => ({
      session_id: "session-1",
      turn_id: "turn-1",
      prompt: "mock hook fix prompt",
      model_ref: MODEL_REF,
      warnings: [],
    }),
    "git/resolve_conflicts": () => ({
      session_id: "session-1",
      turn_id: "turn-1",
      prompt: "mock conflict prompt",
      model_ref: MODEL_REF,
      warnings: [],
    }),
    "git/ci_failures": () => ({ available: false, error: "Mock host không chạy gh.", runs: [] }),
    "git/ci_log": () => ({ ok: true, output: "", output_truncated: false }),
    "git/ci_fix_task": () => ({
      session_id: "session-1",
      run_id: "run_mock",
      task_id: "task_mock",
      dispatch_id: "disp_mock",
    }),
    "changeset/list": (params) => ({ changesets: listChangesets(params) }),

    "changeset/get": (params) => {
      const changeset = changesetById(params.changeset_id);
      const files = params.path
        ? changeset.files.filter((file) => file.path === params.path)
        : changeset.files;
      return {
        changeset_id: changeset.changesetId,
        workspace_id: changeset.workspaceId,
        ...(changeset.sessionId === undefined ? {} : { session_id: changeset.sessionId }),
        ...(changeset.turnId === undefined ? {} : { turn_id: changeset.turnId }),
        ...(changeset.toolCallId === undefined ? {} : { tool_call_id: changeset.toolCallId }),
        source: changeset.source,
        status: changeset.status,
        review_state: changeset.reviewState,
        created_ms: changeset.createdMs,
        ...(changeset.modelRef === undefined ? {} : { model_ref: changeset.modelRef }),
        files: files.map(publicFile),
      };
    },

    "changeset/review": (params) => {
      const targets: MockChangeSet[] = [];
      let workspaceId: string | undefined;
      if (params.changeset_id) {
        const changeset = changesetById(params.changeset_id);
        targets.push(changeset);
        workspaceId = changeset.workspaceId;
      } else if (params.turn_id) {
        for (const changeset of state.changesets.values()) {
          if (changeset.turnId === params.turn_id) {
            targets.push(changeset);
            workspaceId = changeset.workspaceId;
          }
        }
        targets.reverse();
      } else {
        throw mockError("Thiếu changeset_id hoặc turn_id", { code: "invalid_params" });
      }
      if (!workspaceId) throw mockError("ChangeSet không tồn tại", { code: "not_found" });
      const workspace = workspaceById(workspaceId);
      const reverted: string[] = [];
      const conflicts: ReviewConflict[] = [];
      const touched = new Set<string>();
      for (const changeset of targets) {
        const result = reviewOne(state, workspace, changeset, params);
        reverted.push(...result.reverted);
        conflicts.push(...result.conflicts);
        for (const path of result.touched) touched.add(path);
      }
      if (touched.size > 0) {
        emitWorkspace(state, workspace, {
          type: "files_changed",
          paths: [...touched],
          source: "revert",
        });
      }
      for (const changeset of targets) {
        emitWorkspace(state, workspace, {
          type: "review_changed",
          changeset_id: changeset.changesetId,
        });
      }
      return {
        reverted,
        conflicts,
        changesets: targets.map(summaryOf),
      };
    },

    "review/note.add": (params) => {
      const changeset = changesetById(params.changeset_id);
      const lines = noteSideLines(changeset, params.path, params.side);
      const start = Number(params.start_line);
      const end = Number(params.end_line);
      if (start < 1 || end < start || end > lines.length) {
        throw mockError("Khoảng dòng không hợp lệ", { code: "invalid_params" });
      }
      if (params.body.trim().length === 0) {
        throw mockError("Nội dung ghi chú trống", { code: "invalid_params" });
      }
      state.reviewNoteCounter += 1;
      const now = state.clock;
      const note: ReviewNote = {
        id: `note_${state.reviewNoteCounter}`,
        changeset_id: params.changeset_id,
        path: params.path,
        start_line: params.start_line,
        end_line: params.end_line,
        side: params.side,
        body: params.body,
        resolved: false,
        created_ms: now,
        updated_ms: now,
        anchor: makeMockAnchor(lines, start, end),
      };
      state.reviewNotes.set(note.id, note);
      return { note: structuredClone(note) };
    },

    "review/note.update": (params) => {
      const note = state.reviewNotes.get(params.note_id);
      if (!note) throw mockError("Ghi chú không tồn tại", { code: "not_found" });
      if (params.body !== undefined) {
        if (params.body.trim().length === 0) {
          throw mockError("Nội dung ghi chú trống", { code: "invalid_params" });
        }
        note.body = params.body;
      }
      const start = Number(params.start_line ?? note.start_line);
      const end = Number(params.end_line ?? note.end_line);
      const side = params.side ?? note.side;
      if (start !== Number(note.start_line) || end !== Number(note.end_line) || side !== note.side) {
        const changeset = changesetById(note.changeset_id);
        const lines = noteSideLines(changeset, note.path, side);
        if (start < 1 || end < start || end > lines.length) {
          throw mockError("Khoảng dòng không hợp lệ", { code: "invalid_params" });
        }
        note.start_line = start;
        note.end_line = end;
        note.side = side;
        note.anchor = makeMockAnchor(lines, start, end);
      }
      note.updated_ms = state.clock;
      return { note: structuredClone(note) };
    },

    "review/note.resolve": (params) => {
      const note = state.reviewNotes.get(params.note_id);
      if (!note) throw mockError("Ghi chú không tồn tại", { code: "not_found" });
      note.resolved = params.resolved;
      note.updated_ms = state.clock;
      return { note: structuredClone(note) };
    },

    "review/note.delete": (params) => {
      if (!state.reviewNotes.delete(params.note_id)) {
        throw mockError("Ghi chú không tồn tại", { code: "not_found" });
      }
      return { note_id: params.note_id };
    },

    "review/note.list": (params) => {
      changesetById(params.changeset_id);
      const notes = [...state.reviewNotes.values()]
        .filter((note) => note.changeset_id === params.changeset_id)
        .sort((a, b) =>
          a.path.localeCompare(b.path) ||
          Number(a.start_line) - Number(b.start_line) ||
          Number(a.end_line) - Number(b.end_line) ||
          a.id.localeCompare(b.id),
        );
      return { notes: notes.map((note) => structuredClone(note)) };
    },

    "models/list": () => ({
      models: [...MODELS, ...state.pulledModels].map((model) => ({
        ...model,
        has_key: state.credentials[model.provider_id] ?? false,
        health: mockModelHealth(model),
      })),
    }),

    "models/refresh": (params) => {
      if (params.provider_id) {
        const provider = state.providers.find((entry) => entry.id === params.provider_id);
        if (!provider) throw mockError("Provider không tồn tại", { code: "not_found" });
      }
      const now = Date.now();
      const targetProviders = params.provider_id
        ? state.providers.filter((entry) => entry.id === params.provider_id)
        : state.providers;
      for (const provider of targetProviders) {
        const callId = `catalog-mock-${now}-${provider.id}`;
        state.apiCalls.unshift({
          call_id: callId,
          provider_id: provider.id,
          model_id: "",
          protocol: provider.protocol,
          source: "catalog",
          started_ms: now,
          ended_ms: now + 95,
          duration_ms: 95,
          ok: true,
        });
      }
      const count = [...MODELS, ...state.pulledModels].filter(
        (model) => params.provider_id === undefined || model.provider_id === params.provider_id,
      ).length;
      emitHostUpdate(state, { type: "catalog_changed" });
      emitHostUpdate(state, { type: "usage_recorded", call_id: `catalog-mock-${now}` });
      return { models: count };
    },

    "providers/list": () => ({ providers: state.providers.map((provider) => ({ ...provider })) }),

    "providers/upsert": (params) => {
      const existing = state.providers.find((provider) => provider.id === params.id);
      if (existing?.builtin) {
        throw mockError("Không thể sửa provider có sẵn", { code: "invalid_params" });
      }
      const protocols = [
        params.protocol,
        ...(params.protocols ?? []).filter((p) => p !== params.protocol),
      ];
      const provider: ProviderInfo = {
        id: params.id,
        name: params.name,
        protocol: params.protocol,
        protocols,
        base_url: params.base_url,
        auth: params.auth,
        builtin: false,
      };
      const index = state.providers.findIndex((entry) => entry.id === params.id);
      if (index === -1) state.providers.push(provider);
      else state.providers[index] = provider;
      emitHostUpdate(state, { type: "catalog_changed" });
      return {};
    },

    "providers/remove": (params) => {
      if (state.providers.find((provider) => provider.id === params.id)?.builtin) {
        throw mockError("Không thể xóa provider có sẵn", { code: "invalid_params" });
      }
      state.providers = state.providers.filter((provider) => provider.id !== params.id);
      delete state.credentials[params.id];
      emitHostUpdate(state, { type: "catalog_changed" });
      return {};
    },

    "providers/test": (params) => {
      const provider = state.providers.find((entry) => entry.id === params.provider_id);
      const known =
        provider !== undefined ||
        params.provider_id === "gemini" ||
        params.provider_id === "exa";
      if (!known) throw mockError("Provider không tồn tại", { code: "not_found" });
      const now = Date.now();
      const callId = `probe-mock-${now}-${params.provider_id}`;
      if (provider?.auth !== "none" && !(state.credentials[params.provider_id] ?? false)) {
        state.apiCalls.unshift({
          call_id: callId,
          provider_id: params.provider_id,
          model_id: "",
          ...(provider?.protocol ? { protocol: provider.protocol } : {}),
          source: "probe",
          started_ms: now,
          ended_ms: now + 12,
          duration_ms: 12,
          ok: false,
          error_code: "auth",
          error: "Lỗi xác thực (401/403): Khóa API thiếu, không hợp lệ hoặc bị từ chối.",
        });
        emitHostUpdate(state, { type: "usage_recorded", call_id: callId });
        return { ok: false, latency_ms: 12, error_code: "auth" };
      }
      state.apiCalls.unshift({
        call_id: callId,
        provider_id: params.provider_id,
        model_id: "",
        ...(provider?.protocol ? { protocol: provider.protocol } : {}),
        source: "probe",
        started_ms: now,
        ended_ms: now + 180,
        duration_ms: 180,
        ok: true,
      });
      emitHostUpdate(state, { type: "usage_recorded", call_id: callId });
      if (params.provider_id === "openai-codex") {
        return { ok: true, codex_limits: [{ used_percent: 25, window_minutes: 300 }] };
      }
      return { ok: true, latency_ms: 180 };
    },

    "ollama/status": () => ({
      running: true,
      version: "0.6.2",
      gpu: {
        name: "NVIDIA GeForce RTX 4070",
        vram_total_mib: 12_282,
        vram_used_mib: 5_120,
      },
      loaded: [
        {
          model: "qwen2.5-coder:7b",
          size_vram_mib: 5_120,
          until_ms: Date.now() + 5 * 60_000,
        },
      ],
    }),

    "ollama/pull": async (params) => {
      const model = params.model.trim();
      if (model.length === 0) throw mockError("Tên model rỗng", { code: "invalid_params" });
      const total = 100;
      const steps: [number, string][] = [
        [0, "pulling manifest"],
        [40, "downloading"],
        [100, "verifying"],
        [100, "success"],
      ];
      for (const [completed, status] of steps) {
        emitHostUpdate(state, { type: "ollama_pull", model, completed, total, status });
        await new Promise((resolve) => setTimeout(resolve, 80));
      }
      const exists = [...MODELS, ...state.pulledModels].some(
        (entry) => entry.provider_id === "ollama" && entry.model_id === model,
      );
      if (!exists) {
        state.pulledModels.push({
          provider_id: "ollama",
          model_id: model,
          display_name: model,
          protocol: "ollama",
          supports_tools: true,
          supports_reasoning: false,
          has_key: false,
          local: true,
          vram_mib: 4_096,
        });
      }
      emitHostUpdate(state, { type: "catalog_changed" });
      return {};
    },

    "budgets/status": () => ({
      budgets: (state.settings.budgets ?? []).map((budget) => {
        const spent = budgetSpent(state, budget);
        const limit = Number(budget.limit_usd);
        const ratio = limit > 0 ? spent / limit : spent > 0 ? 2 : 0;
        return {
          ...budget,
          spent_usd: spent.toFixed(4),
          reserved_usd: "0",
          state: ratio >= 1 ? "exceeded" : ratio >= 0.8 ? "warn" : "ok",
        };
      }),
    }),

    "vm/status": ({ session_id }) => {
      const session = state.sessions.get(session_id);
      const root = session?.vmRootWorkload ?? false;
      const running = session?.execution === "vm" && session.activeTurnId !== undefined;
      const memoryMib = session?.vmMemoryMib ?? session?.vmRamMib ?? 4096;
      const capacityMib = Math.max(memoryMib, session?.vmRamMaxMib ?? memoryMib * 4);
      const features = mockVmFeatures({
        running,
        root,
        processors: session?.vmProcessors ?? 2,
        memoryMib,
        capacityMib,
        gui: session?.vmGui === true,
        guiTemplateReady: state.vmGuiTemplate === "ready",
        displayConnected: state.vmDisplays.get(session_id)?.guestConnected ?? false,
        network: session?.vmNetwork ?? "default",
      });
      return {
        session_id,
        state: session?.sharedVm ? ("stopped" as const) : ("not_created" as const),
        preset: "default" as const,
        root,
        features,
      };
    },
    "vm/list": ({ workspace_id }) => {
      workspaceById(workspace_id);
      const sessions = [...state.sessions.values()]
        .filter((session) => session.workspaceId === workspace_id && session.execution === "vm")
        .sort((left, right) => right.updatedMs - left.updatedMs)
        .map((session) => {
          const root = session.vmRootWorkload ?? false;
          const running = session.activeTurnId !== undefined;
          const memoryMib = session.vmMemoryMib ?? session.vmRamMib ?? 4096;
          const capacityMib = Math.max(memoryMib, session.vmRamMaxMib ?? memoryMib * 4);
          const features = mockVmFeatures({
            running,
            root,
            processors: session.vmProcessors ?? 2,
            memoryMib,
            capacityMib,
            gui: session.vmGui === true,
            guiTemplateReady: state.vmGuiTemplate === "ready",
            displayConnected: state.vmDisplays.get(session.sessionId)?.guestConnected ?? false,
            network: session.vmNetwork ?? "default",
          });
          return {
            session_id: session.sessionId,
            ...(session.title === undefined ? {} : { title: session.title }),
            updated_ms: session.updatedMs,
            status: {
              session_id: session.sessionId,
              state: running ? ("running" as const) : ("stopped" as const),
              preset: "default" as const,
              root,
              features,
            },
          };
        });
      return { sessions };
    },
    // --- G6 V6-A (màn hình, can thiệp lệnh): dữ liệu giả lập đầy đủ.
    "vm/exec_list": ({ session_id }) => {
      const session = state.sessions.get(session_id);
      if (!session || session.execution !== "vm" || !session.activeTurnId) {
        return { execs: [] };
      }
      const store = state as MockState & {
        vmExecCancelled?: Set<string>;
        vmExecStartedMs?: Map<string, number>;
        vmStdinClosed?: Set<string>;
      };
      const cancelled = (store.vmExecCancelled ??= new Set<string>());
      const execId = `exec-mock-${session.sessionId}-${session.activeTurnId}`;
      if (cancelled.has(execId)) return { execs: [] };
      const started = (store.vmExecStartedMs ??= new Map<string, number>());
      let startedMs = started.get(execId);
      if (startedMs === undefined) {
        startedMs = Date.now() - 2_500;
        started.set(execId, startedMs);
      }
      const statuses = new Map<string, string>();
      for (const event of session.events) {
        const update = event.update;
        if (update.type === "tool_call") {
          statuses.set(update.tool_call_id, "pending");
        } else if (update.type === "tool_call_update") {
          statuses.set(update.tool_call_id, update.status);
        }
      }
      let toolCallId: string | undefined;
      for (const [id, status] of statuses) {
        if (status === "pending" || status === "running") toolCallId = id;
      }
      return {
        execs: [
          {
            exec_id: execId,
            session_id: session.sessionId,
            ...(toolCallId === undefined ? {} : { tool_call_id: toolCallId }),
            command: "cargo test --workspace",
            cwd_guest: "/work",
            started_ms: startedMs,
            stdin_open: !(store.vmStdinClosed?.has(execId) ?? false),
            state: "running" as const,
            detached: false,
          },
        ],
      };
    },
    "vm/exec_output": ({ exec_id }) => ({
      text: `output giả lập của ${exec_id}\n`,
      truncated: false,
      state: "exited" as const,
      exit_code: 0,
    }),
    "vm/exec_forget": () => ({ forgotten: true }),
    "vm/terminal_open": ({ session_id, cols, rows }) => {
      const session = state.sessions.get(session_id);
      if (!session || session.execution !== "vm") {
        throw mockError("Phiên này không chạy trong máy ảo nên không mở được terminal.", {
          code: "invalid_params",
        });
      }
      if (!session.vmRootWorkload) {
        throw mockError("Terminal cần daemon guest (phiên root, mạng Default)", {
          code: "invalid_params",
        });
      }
      if (state.vmTerminals.size >= 4) {
        throw mockError("Mỗi phiên chỉ mở được tối đa 4 terminal.", { code: "invalid_params" });
      }
      const terminalId = `term-mock-${++state.terminalCounter}`;
      const buffer = `Máy ảo giả lập (${cols}x${rows})\r\n$ `;
      state.vmTerminals.set(terminalId, { sessionId: session_id, buffer });
      return { terminal_id: terminalId };
    },
    "vm/terminal_read": ({ terminal_id, offset }) => {
      const terminal = state.vmTerminals.get(terminal_id);
      if (!terminal) {
        throw mockError("Không tìm thấy terminal.", { code: "not_found" });
      }
      const start = Math.max(0, Math.min(Number(offset), terminal.buffer.length));
      const chunk = terminal.buffer.slice(start);
      return {
        data_base64: encodeBase64Text(chunk),
        next_offset: terminal.buffer.length,
        exited: false,
      };
    },
    "vm/terminal_write": ({ terminal_id, data_base64 }) => {
      const terminal = state.vmTerminals.get(terminal_id);
      if (!terminal) {
        throw mockError("Không tìm thấy terminal.", { code: "not_found" });
      }
      const text = decodeBase64Text(data_base64);
      terminal.buffer += text.replace(/\r/g, "");
      return { accepted_bytes: new TextEncoder().encode(text).length };
    },
    "vm/terminal_resize": ({ terminal_id, cols, rows }) => {
      if (!state.vmTerminals.has(terminal_id)) {
        throw mockError("Không tìm thấy terminal.", { code: "not_found" });
      }
      return { cols, rows };
    },
    "vm/terminal_close": ({ terminal_id }) => {
      state.vmTerminals.delete(terminal_id);
      return { terminal_id };
    },
    "vm/exec_cancel": ({ session_id, exec_id }) => {
      const session = state.sessions.get(session_id);
      const store = state as MockState & { vmExecCancelled?: Set<string> };
      const cancelled = (store.vmExecCancelled ??= new Set<string>());
      if (!session || session.execution !== "vm" || !session.activeTurnId) {
        return { cancelled: false };
      }
      const current = `exec-mock-${session.sessionId}-${session.activeTurnId}`;
      if (exec_id !== current || cancelled.has(exec_id)) return { cancelled: false };
      cancelled.add(exec_id);
      return { cancelled: true };
    },
    "vm/exec_stdin": ({ exec_id, data, close }) => {
      const store = state as MockState & { vmStdinClosed?: Set<string> };
      const closed = (store.vmStdinClosed ??= new Set<string>());
      if (closed.has(exec_id)) return { accepted_bytes: 0, stdin_open: false };
      const accepted = new TextEncoder().encode(data).length;
      if (close) closed.add(exec_id);
      return { accepted_bytes: accepted, stdin_open: !close };
    },
    "vm/processes": ({ session_id }) => {
      const session = state.sessions.get(session_id);
      const processes =
        session?.execution === "vm"
          ? [
              {
                pid: 1,
                ppid: 0,
                user: "root",
                cpu_percent_x100: 18,
                rss_bytes: 3_145_728,
                elapsed_s: 42,
                command: "/sbin/init",
              },
              {
                pid: 148,
                ppid: 1,
                user: "root",
                cpu_percent_x100: 7,
                rss_bytes: 4_194_304,
                elapsed_s: 40,
                command: "sshd: agent@pts/0",
              },
              {
                pid: 236,
                ppid: 148,
                user: "agent",
                cpu_percent_x100: 12_340,
                rss_bytes: 48_234_496,
                elapsed_s: 17,
                command: "cargo test --workspace",
              },
              {
                pid: 251,
                ppid: 236,
                user: "agent",
                cpu_percent_x100: 3_510,
                rss_bytes: 94_371_840,
                elapsed_s: 4,
                command: "rustc --crate-name windagent_vm",
              },
            ]
          : [];
      return { processes, sampled_ms: Date.now(), busy: false };
    },
    "vm/console": ({ session_id }) => {
      const session = state.sessions.get(session_id);
      if (session?.execution !== "vm") return { text: "", truncated: false };
      return {
        text: [
          "[0.000] NVX guest: Linux 6.6 (microVM)",
          "[0.284] virtio-blk: work shared mounted at /work",
          "[0.512] virtio-net: interface eth0 up",
          "[1.045] agent: ready",
        ].join("\n"),
        truncated: false,
      };
    },
    // --- hết V6-A.
    // --- G6 V6-C (tệp đồng bộ): khung, đợt V6-C thay bằng dữ liệu giả lập đầy đủ.
    "vm/changes": () => ({
      files: [
        { path: "assets/logo.png", change: "added" as const, conflict: false, guest_size: 20_480 },
        { path: "src/sync.ts", change: "modified" as const, conflict: true, guest_size: 1_248 },
        { path: "src/util.ts", change: "added" as const, conflict: false, guest_size: 512 },
        { path: "tests/old.test.ts", change: "deleted" as const, conflict: false },
      ],
      computed_ms: 8,
    }),
    "vm/diff": ({ path }) => {
      const diffs: Record<
        string,
        { host_text?: string; guest_text?: string; binary: boolean; too_large: boolean }
      > = {
        "src/sync.ts": {
          host_text:
            'import { Queue } from "./queue";\n\nexport function sync(queue: Queue<string>): string[] {\n  return queue.drain();\n}\n',
          guest_text:
            'import { Queue } from "./queue";\n\nexport function sync(queue: Queue<string>): string[] {\n  const items = queue.drain();\n  return items.filter((item) => item.length > 0);\n}\n',
          binary: false,
          too_large: false,
        },
        "src/util.ts": {
          guest_text:
            'export function slugify(value: string): string {\n  return value.trim().toLowerCase().replace(/\\s+/g, "-");\n}\n',
          binary: false,
          too_large: false,
        },
        "tests/old.test.ts": {
          host_text:
            'import { test } from "bun:test";\n\ntest("queue", () => {\n  // removed in guest\n});\n',
          binary: false,
          too_large: false,
        },
        "assets/logo.png": {
          binary: true,
          too_large: false,
        },
      };
      const found = diffs[path];
      if (!found) return { path, binary: false, too_large: false };
      return { path, ...found };
    },
    "vm/sync_log": ({ limit }) => {
      const base = 1_800_000_000_000;
      const entries = [
        {
          at_ms: base + 120_000,
          direction: "import" as const,
          trigger: "user" as const,
          files_changed: 2,
          files_deleted: 1,
          conflicts: ["src/sync.ts"],
          duration_ms: 184,
        },
        {
          at_ms: base + 114_000,
          direction: "resolve" as const,
          trigger: "user" as const,
          files_changed: 1,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 42,
        },
        {
          at_ms: base + 108_000,
          direction: "export" as const,
          trigger: "user" as const,
          files_changed: 3,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 210,
        },
        {
          at_ms: base + 102_000,
          direction: "vm_to_work" as const,
          trigger: "exec" as const,
          files_changed: 1,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 96,
        },
        {
          at_ms: base + 96_000,
          direction: "host_to_vm" as const,
          trigger: "exec" as const,
          files_changed: 0,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 58,
        },
        {
          at_ms: base + 90_000,
          direction: "vm_to_work" as const,
          trigger: "turn_end" as const,
          files_changed: 2,
          files_deleted: 1,
          conflicts: [],
          duration_ms: 132,
        },
        {
          at_ms: base + 84_000,
          direction: "host_to_vm" as const,
          trigger: "turn_start" as const,
          files_changed: 1,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 74,
        },
        {
          at_ms: base + 78_000,
          direction: "import" as const,
          trigger: "user" as const,
          files_changed: 1,
          files_deleted: 0,
          conflicts: ["src/sync.ts"],
          duration_ms: 155,
        },
        {
          at_ms: base + 72_000,
          direction: "resolve" as const,
          trigger: "user" as const,
          files_changed: 1,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 39,
        },
        {
          at_ms: base + 66_000,
          direction: "export" as const,
          trigger: "user" as const,
          files_changed: 0,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 61,
          error: "Không kết nối được tiến trình máy ảo.",
        },
        {
          at_ms: base + 60_000,
          direction: "vm_to_work" as const,
          trigger: "exec" as const,
          files_changed: 4,
          files_deleted: 2,
          conflicts: [],
          duration_ms: 118,
        },
        {
          at_ms: base + 54_000,
          direction: "host_to_vm" as const,
          trigger: "turn_start" as const,
          files_changed: 3,
          files_deleted: 0,
          conflicts: [],
          duration_ms: 81,
        },
      ];
      const capped = Math.max(1, Math.min(500, Math.floor(limit ?? 100)));
      return { entries: entries.slice(0, capped) };
    },
    // --- hết V6-C.
    // --- G6 V6-B (chỉ dẫn giữa lượt): khung, đợt V6-B hiện thực.
    "session/steer": (params) => {
      const session = sessionById(params.session_id);
      const stream = state.streams.get(session.sessionId);
      const active =
        session.activeTurnId !== undefined &&
        session.activeTurnId === params.turn_id &&
        stream !== undefined &&
        stream.turnId === params.turn_id &&
        !stream.cancelled;
      if (!active) return { accepted: false };
      emitSession(state, session, {
        type: "user_message",
        item_id: `item-${params.turn_id}-steer-${session.nextSeq}`,
        content: params.content,
      });
      return { accepted: true };
    },
    // --- hết V6-B.
    "vm/stop": ({ session_id }) => {
      const display = state.vmDisplays.get(session_id);
      if (display) display.holder = "agent";
      return { session_id, state: "stopped" as const };
    },
    "vm/kill": ({ session_id }) => {
      const display = state.vmDisplays.get(session_id);
      if (display) display.holder = "agent";
      return { session_id, state: "stopped" as const };
    },
    "vm/resize": ({ session_id }) => ({ session_id, state: "stopped" as const }),
    "vm/resources": ({ session_id }) => vmResourcesView(session_id),
    "vm/resources_set": ({
      session_id,
      vcpu,
      memory_mib,
      autoscale_cpu,
      autoscale_memory,
    }) => {
      const session = state.sessions.get(session_id);
      if (session && session.execution === "vm") {
        if (vcpu !== undefined) {
          const next = Number(vcpu);
          const max = session.vmProcessors ?? 2;
          if (next < 1 || next > max) {
            throw mockError("Số vCPU vượt quá mức tối đa của máy ảo", {
              code: "invalid_params",
            });
          }
          session.vmOnlineVcpu = next;
        }
        if (memory_mib !== undefined) {
          const next = Number(memory_mib);
          const min = session.vmRamMib ?? 4096;
          const capacity = Math.max(
            min,
            session.vmRamMaxMib ?? Math.min(Math.max(min * 4, min), 16_384),
          );
          if (next < min) {
            throw mockError(
              "guest chưa nhả được RAM: Kernel cần MEMORY_HOTREMOVE để giảm RAM khi đang chạy (hiện chỉ tăng được).",
              { code: "invalid_params" },
            );
          }
          if (next > capacity || next % 128 !== 0) {
            throw mockError(
              `RAM ${next} MiB không hợp lệ: phải là bội 128 MiB trong [${min}, ${capacity}] MiB`,
              { code: "invalid_params" },
            );
          }
          session.vmMemoryMib = next;
          if (autoscale_memory === undefined) session.vmAutoscaleMemory = false;
        }
        if (autoscale_cpu !== undefined) session.vmAutoscaleCpu = autoscale_cpu;
        if (autoscale_memory !== undefined) session.vmAutoscaleMemory = autoscale_memory;
      }
      return vmResourcesView(session_id);
    },
    "vm/set_network": ({ session_id, preset }) => {
      const session = state.sessions.get(session_id);
      if (session) session.vmNetwork = preset;
      return { session_id, state: "stopped" as const };
    },
    // --- G6 D2 (màn hình trực tiếp): giả lập relay đã có guest nối sẵn.
    "vm/display_open": ({ session_id }) => {
      const session = state.sessions.get(session_id);
      if (!session) {
        throw mockError("Không tìm thấy phiên.", { code: "not_found" });
      }
      if (session.execution !== "vm") {
        throw mockError("Phiên này không chạy trong máy ảo nên không mở được màn hình.", {
          code: "invalid_params",
        });
      }
      if (!session.vmRootWorkload) {
        throw mockError(
          "Màn hình máy ảo cần phiên chạy root trong guest (bật root_workload khi tạo phiên) để cài xvfb, openbox, x11vnc.",
          { code: "invalid_params" },
        );
      }
      if ((session.vmNetwork ?? "default") !== "default") {
        throw mockError(
          "Không mở được màn hình máy ảo: preset mạng hiện tại không phải Default nên guest không nối ngược về cổng màn hình được. Hãy đổi sang preset Default (Internet mở, chặn LAN).",
          { code: "invalid_params" },
        );
      }
      const existing = state.vmDisplays.get(session_id);
      if (existing) {
        return {
          session_id,
          ws_url: existing.wsUrl,
          state: existing.guestConnected ? ("connected" as const) : ("starting" as const),
          holder: existing.holder,
        };
      }
      const display = {
        wsUrl: `ws://127.0.0.1:5901/?token=${nextDisplayTicket()}`,
        guestConnected: true,
        viewerConnected: true,
        holder: "agent" as VmDisplayLeaseHolder,
      };
      state.vmDisplays.set(session_id, display);
      return {
        session_id,
        ws_url: display.wsUrl,
        state: "connected" as const,
        holder: display.holder,
      };
    },
    "vm/display_close": ({ session_id }) => {
      state.vmDisplays.delete(session_id);
      return { session_id };
    },
    "vm/display_status": ({ session_id }) => {
      const display = state.vmDisplays.get(session_id);
      return {
        session_id,
        guest_connected: display?.guestConnected ?? false,
        viewer_connected: display?.viewerConnected ?? false,
        holder: display?.holder ?? "agent",
      };
    },
    "vm/display_ticket": ({ session_id }) => {
      const display = state.vmDisplays.get(session_id);
      if (!display) {
        throw mockError("Màn hình máy ảo chưa mở.", { code: "invalid_params" });
      }
      display.wsUrl = `ws://127.0.0.1:5901/?token=${nextDisplayTicket()}`;
      return { ws_url: display.wsUrl };
    },
    "vm/display_lease": ({ session_id, holder }) => {
      const display = state.vmDisplays.get(session_id);
      if (!display) {
        throw mockError("Phiên này không có màn hình máy ảo đang gắn.", {
          code: "invalid_params",
        });
      }
      display.holder = holder;
      return { session_id, holder };
    },
    // --- hết G6 D2.
    // --- G6 agent-vm: P3 vm/orphans, P4 vm/gui_template (Missing → Building → Ready).
    "vm/orphans": ({ apply }) => {
      const store = state as MockState & {
        vmOrphans?: {
          kind: "process" | "session_dir" | "temp_dir";
          session_id?: string;
          pid?: number;
          path?: string;
          bytes?: number;
          reason: string;
          cleaned: boolean;
        }[];
      };
      const current = (store.vmOrphans ??= [
        {
          kind: "process" as const,
          session_id: "old-session-remote",
          pid: 4242,
          path: "D:\\Root_Agent\\sessions\\old-session-remote",
          reason: "Tiến trình OpenVMM của phiên old-session-remote không còn trong danh sách phiên sống",
          cleaned: false,
        },
        {
          kind: "session_dir" as const,
          session_id: "dead-session-0001",
          path: "D:\\Root_Agent\\sessions\\dead-session-0001",
          bytes: 73_400_320,
          reason: "Thư mục phiên không có phiên sống, không có tiến trình dùng và cũ hơn 10 phút",
          cleaned: false,
        },
        {
          kind: "temp_dir" as const,
          path: "C:\\Users\\user\\AppData\\Local\\Temp\\windagent-vm-poc",
          bytes: 1_048_576,
          reason: "Thư mục tạm windagent-vm- cũ hơn 1 giờ và không có tiến trình dùng",
          cleaned: false,
        },
      ]);
      const orphans = current.map((orphan) => ({
        ...orphan,
        cleaned: apply ? true : orphan.cleaned,
      }));
      const freed_bytes = apply
        ? current.reduce((sum, orphan) => sum + Number(orphan.bytes ?? 0), 0)
        : 0;
      if (apply) store.vmOrphans = [];
      return { orphans, freed_bytes };
    },
    "vm/gui_template": ({ build }) => {
      if (build && state.vmGuiTemplate === "missing") {
        state.vmGuiTemplate = "building";
        setTimeout(() => {
          state.vmGuiTemplate = "ready";
        }, 50);
      }
      if (state.vmGuiTemplate === "building") {
        return { state: "building" as const, message: "đang cài gói trong máy ảo tạm…" };
      }
      if (state.vmGuiTemplate === "ready") {
        return {
          state: "ready" as const,
          version: "gui-1+cua-driver-0.76.7",
          path: "mock/templates/gui-1+cua-driver-0.76.7.ext4",
          size_bytes: 16 * 1024 * 1024 * 1024,
        };
      }
      return { state: "missing" as const };
    },
    // --- G7 P3: máy ảo dùng chung nhiều agent (agent_vm/*).
    "agent_vm/status": () => mockAgentVmStatus(state.agentVm),
    "agent_vm/start": () => {
      state.agentVm.state = "running";
      if (state.agentVm.onlineProcessors === undefined) {
        state.agentVm.onlineProcessors = state.agentVm.processors;
      }
      return mockAgentVmStatus(state.agentVm);
    },
    "agent_vm/stop": ({ force }) => {
      state.agentVm.state = "stopped";
      state.agentVm.onlineProcessors = undefined;
      state.agentVm.bootId = undefined;
      state.agentVm.uptimeS = undefined;
      return { ...mockAgentVmStatus(state.agentVm), message: force ? "Đã kill máy ảo" : undefined };
    },
    "agent_vm/set_resources": ({ processors, memory_mib }) => {
      if (processors !== undefined) {
        state.agentVm.processors = processors;
        state.agentVm.onlineProcessors = Math.min(
          processors,
          state.agentVm.onlineProcessors ?? processors,
        );
      }
      if (memory_mib !== undefined) {
        state.agentVm.memoryMib = memory_mib;
      }
      return mockAgentVmStatus(state.agentVm);
    },
    "agent_vm/resize_disk": ({ disk_gib }) => {
      if (state.agentVm.diskGib > 0 && disk_gib < state.agentVm.diskGib) {
        throw mockError("Không thu nhỏ được đĩa máy ảo dùng chung; chỉ nới được.", {
          code: "invalid_params",
        });
      }
      const delta = (disk_gib - state.agentVm.diskGib) * 1024 * 1024 * 1024;
      state.agentVm.diskGib = disk_gib;
      state.agentVm.diskTotalBytes += delta;
      state.agentVm.diskFreeBytes = Math.max(0, state.agentVm.diskFreeBytes + delta);
      return mockAgentVmStatus(state.agentVm);
    },
    "agent_vm/build_template": () => {
      if (state.agentVm.templateState === "missing") {
        state.agentVm.templateState = "building";
        state.agentVm.templateMessage = "đang cài công cụ nền và toolchain trong máy ảo tạm…";
        setTimeout(() => {
          state.agentVm.templateState = "ready";
          state.agentVm.templateVersion = "agent-1";
          state.agentVm.templateMessage = undefined;
        }, 80);
      }
      return mockAgentVmTemplate(state.agentVm);
    },
    "agent_vm/cleanup": () => {
      const removed = state.agentVm.sessions.length;
      state.agentVm.sessions = [];
      return { removed };
    },
    // --- hết G6 agent-vm.
    "vm/import": ({ session_id }) => ({
      session_id,
      files_changed: 0,
      files_deleted: 0,
      conflicts: [],
    }),
    "vm/export": ({ session_id }) => ({ session_id, files_changed: 0 }),
    "vm/delete": ({ session_id }) => {
      state.vmDisplays.delete(session_id);
      return { ok: true, state: "not_created" as const };
    },
    "vm/log": () => ({ lines: [] }),
    "vm/resolve_conflict": ({ session_id, path }) => ({
      session_id,
      path,
      resolved: true,
    }),

    "assistant/status": () => ({
      state: "idle" as const,
      model_id: "gemini-4-live",
      voice_name: "Fola",
      capture_mode: "off" as const,
      has_gemini_key: Boolean(state.credentials.gemini),
      mode: "dry_run" as const,
      planner_state: "idle" as const,
      planner_model: "auto",
      decision_model: "local",
      stt_model: "gemini-3.1-flash-lite",
      tasks: [],
    }),
    "assistant/list_sources": () => ({
      screens: [
        {
          id: "monitor:0",
          title: "Màn hình 1 · Chính (1920×1080)",
          width: 1920,
          height: 1080,
          is_primary: true,
        },
      ],
      windows: [
        {
          id: "window:1001",
          title: "WindAgent V2",
          width: 1280,
          height: 800,
        },
      ],
    }),
    "assistant/start": (params) => {
      const model_id = params.model_id ?? "gemini-4-live";
      const voice_name = params.voice_name ?? "Fola";
      const capture_mode = params.capture_mode ?? "off";
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 1,
          update: {
            type: "state_changed",
            state: "connected",
            model_id,
            voice_name,
            capture_mode,
            ...(params.capture_target_id ? { capture_target_id: params.capture_target_id } : {}),
          },
        },
      });
      return { state: "connected" as const, model_id, voice_name };
    },
    "assistant/stop": () => {
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 2,
          update: {
            type: "state_changed",
            state: "idle",
            model_id: "gemini-4-live",
            voice_name: "Fola",
            capture_mode: "off",
          },
        },
      });
      return { state: "idle" as const };
    },
    "assistant/send_audio": () => ({}),
    "assistant/send_text": (params) => {
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 3,
          update: {
            type: "output_transcript",
            text: `Trợ lý Gemini 4 Live đã nhận: "${params.text}"`,
            finished: true,
          },
        },
      });
      notify(state, {
        method: "assistant/update",
        params: { seq: 4, update: { type: "turn_complete" } },
      });
      return {};
    },
    "assistant/set_capture": (params) => ({
      capture_mode: params.mode,
      ...(params.target_id ? { capture_target_id: params.target_id } : {}),
      ...(params.mode === "screen"
        ? { capture_target_title: "Màn hình 1 · Chính (1920×1080)" }
        : params.mode === "window"
          ? { capture_target_title: "WindAgent V2" }
          : {}),
    }),
    "assistant/set_context": () => ({}),
    "assistant/set_mode": (params) => {
      notify(state, {
        method: "assistant/update",
        params: { seq: 10, update: { type: "mode_changed", mode: params.mode } },
      });
      return { mode: params.mode };
    },
    "assistant/set_config": (params) => ({
      planner_model: params.planner_model ?? "auto",
      decision_model: params.decision_model ?? "local",
      stt_model: params.stt_model ?? "gemini-3.1-flash-lite",
    }),
    "assistant/run_task": (params) => {
      const task = {
        id: 1,
        title: params.text,
        status: "active" as const,
      };
      notify(state, {
        method: "assistant/update",
        params: { seq: 11, update: { type: "task_list", tasks: [task] } },
      });
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 12,
          update: { type: "planner_state", state: "planning", detail: "Đang lập kế hoạch…" },
        },
      });
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 13,
          update: {
            type: "output_transcript",
            text: `Đã xử lý tác vụ: "${params.text}"`,
            finished: true,
          },
        },
      });
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 14,
          update: { type: "planner_state", state: "done", detail: "Hoàn thành." },
        },
      });
      return { task };
    },
    "assistant/stop_task": () => {
      notify(state, {
        method: "assistant/update",
        params: {
          seq: 15,
          update: { type: "planner_state", state: "stopped", detail: "Đã dừng." },
        },
      });
      return { state: "stopped" as const };
    },
    "assistant/confirm_reply": () => ({}),
    "assistant/transcribe": () => ({ text: "Mở Notepad" }),

    "browser/status": () => {
      if (state.browserRuns.size === 0) {
        return {
          installed: false,
          profile_exists: false,
          running: false,
          runs: [],
        };
      }
      const runs = [...state.browserRuns.values()].map((run) => ({
        run_id: run.runId,
        session_id: run.sessionId,
        url: run.url,
        state: run.state,
      }));
      return {
        installed: true,
        edge_path: "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
        profile_exists: true,
        running: runs.some((run) => run.state === "running" || run.state === "waiting_owner"),
        runs,
      };
    },

    "browser/open_profile": () => {
      const running = [...state.browserRuns.values()].some(
        (run) => run.state === "running" || run.state === "waiting_owner",
      );
      if (running) {
        throw mockError("Trình duyệt đang chạy trên hồ sơ này", { code: "invalid_params" });
      }
      return {};
    },

    "browser/takeover": (params) => {
      const run = state.browserRuns.get(params.run_id);
      if (!run) throw mockError("Phiên trình duyệt không tồn tại", { code: "not_found" });
      run.state = "paused";
      emitBrowserUpdate(state, run);
      return {};
    },

    "browser/resume": (params) => {
      const run = state.browserRuns.get(params.run_id);
      if (!run) throw mockError("Phiên trình duyệt không tồn tại", { code: "not_found" });
      run.state = "running";
      emitBrowserUpdate(state, run);
      return {};
    },

    "browser/stop": (params) => {
      const run = state.browserRuns.get(params.run_id);
      if (!run) throw mockError("Phiên trình duyệt không tồn tại", { code: "not_found" });
      run.state = "closed";
      emitBrowserUpdate(state, run);
      return {};
    },

    "credentials/prompt": async (params) => {
      await new Promise((resolve) => setTimeout(resolve, 800));
      state.credentials[params.provider_id] = true;
      if (params.provider_id === "openai-codex" && !state.pulledModels.some(m => m.provider_id === params.provider_id)) {
        state.pulledModels.push({
          provider_id: params.provider_id, model_id: "mock-codex", display_name: "Demo · Codex",
          protocol: "openai_responses", supports_tools: true, supports_reasoning: true, has_key: true,
        });
      }
      emitHostUpdate(state, {
        type: "credential_changed",
        provider_id: params.provider_id,
        has_key: true,
      });
      emitHostUpdate(state, { type: "catalog_changed" });
      return { stored: true };
    },

    "credentials/delete": (params) => {
      state.credentials[params.provider_id] = false;
      if (params.provider_id === "openai-codex") {
        state.pulledModels = state.pulledModels.filter(m => m.provider_id !== params.provider_id);
      }
      emitHostUpdate(state, {
        type: "credential_changed",
        provider_id: params.provider_id,
        has_key: false,
      });
      emitHostUpdate(state, { type: "catalog_changed" });
      return {};
    },

    "credentials/status": () =>
      Object.entries(state.credentials).map(([providerId, hasKey]) => ({
        provider_id: providerId,
        has_key: hasKey,
      })),

    "usage/summary": (params) => ({
      groups: aggregateUsage(state.usage, Number(params.from), Number(params.to), params.group_by),
    }),

    "usage/calls": (params) => {
      const from = Number(params.from);
      const to = Number(params.to);
      const limit = Math.max(1, Math.min(500, Number(params.limit ?? 100)));
      const inRange = state.apiCalls.filter((entry) => {
        const ts = Number(entry.started_ms);
        if (ts < from || ts >= to) return false;
        if (params.provider_id !== undefined && entry.provider_id !== params.provider_id) {
          return false;
        }
        return true;
      });
      const errorCount = inRange.filter((entry) => !entry.ok).length;
      const filtered = params.only_errors ? inRange.filter((entry) => !entry.ok) : inRange;
      const sorted = [...filtered].sort(
        (left, right) =>
          Number(right.started_ms) - Number(left.started_ms) ||
          right.call_id.localeCompare(left.call_id),
      );
      return {
        calls: sorted.slice(0, limit),
        total: inRange.length,
        error_count: errorCount,
      };
    },

    "settings/get": () => ({ settings: structuredClone(state.settings) }),

    "settings/update": (params) => {
      if (params.settings.max_steps < 1) {
        throw mockError("max_steps phải lớn hơn 0", { code: "invalid_params" });
      }
      if (
        params.settings.command_timeout_s < 1 ||
        params.settings.command_timeout_s > 1800
      ) {
        throw mockError("command_timeout_s phải từ 1 đến 1800", { code: "invalid_params" });
      }
      const triggers = params.settings.orchestration?.triggers;
      if (triggers) {
        if (triggers.webhook_bind !== "127.0.0.1" && triggers.webhook_bind !== "::1") {
          throw mockError("webhook_bind chỉ được là 127.0.0.1 hoặc ::1", {
            code: "invalid_params",
          });
        }
        if (!mockSafeInteger(triggers.webhook_port ?? 0, 0, 65535)) {
          throw mockError("webhook_port phải từ 0 đến 65535", { code: "invalid_params" });
        }
        if (!mockSafeInteger(triggers.webhook_rate_limit_per_min ?? 60, 1, 600)) {
          throw mockError("webhook_rate_limit_per_min phải từ 1 đến 600", {
            code: "invalid_params",
          });
        }
        if (!mockSafeInteger(triggers.default_poll_interval_secs ?? 60, 1, 3600)) {
          throw mockError("default_poll_interval_secs phải từ 1 đến 3600", {
            code: "invalid_params",
          });
        }
      }
      state.settings = structuredClone(params.settings);
      return { settings: structuredClone(state.settings) };
    },

    "agents/list": (): AgentInfo[] => {
      const agents = [
        { name: "codex", command: "codex", version: "0.48.2" },
        { name: "claude_code", command: "claude", version: "2.0.14" },
      ];
      return agents.map((agent) => ({
        ...agent,
        enabled:
          state.settings.external_agents.find((entry) => entry.agent === agent.name)
            ?.enabled ?? true,
      }));
    },

    "blob/read": (params) => {
      const blob = state.blobs.get(params.ref);
      if (blob === undefined) {
        throw mockError("Blob không tồn tại", { code: "not_found" });
      }
      const bytes = typeof blob === "string" ? new TextEncoder().encode(blob) : blob;
      const offset = Math.max(0, Number(params.offset));
      const len = Math.max(0, Number(params.len));
      const slice = bytes.slice(offset, offset + len);
      if (params.encoding === "base64") {
        return {
          content: bytesToBase64(slice),
          total_len: bytes.length,
          encoding: "base64",
        };
      }
      if (params.encoding === "utf8") {
        return {
          content: new TextDecoder().decode(slice),
          total_len: bytes.length,
          encoding: "utf8",
        };
      }
      return {
        content: new TextDecoder().decode(slice),
        total_len: bytes.length,
      };
    },
  };

  Object.assign(
    handlers,
    createCodegraphMock((_target, update) => {
      for (const workspace of state.workspaces.values()) emitWorkspace(state, workspace, update);
    }),
  );

  const readWorkspaceFile = handlers["fs/read"]!;
  const graphSources = new Map(buildMockGraph().files.map((file) => [file.path, file]));
  handlers["fs/read"] = (params) => {
    const file = graphSources.get(params.path);
    const workspace = state.workspaces.get(params.workspace_id);
    if (file && workspace && !workspace.files.has(params.path)) {
      const content = mockSource(file);
      workspace.files.set(params.path, { content, version: versionFor(state, content) });
    }
    return readWorkspaceFile(params);
  };

  const call: HostClient["call"] = async <M extends Method>(
    method: M,
    params: MethodTypes[M]["params"],
  ): Promise<MethodTypes[M]["result"]> => {
    const handler = handlers[method] as
      | ((value: MethodTypes[M]["params"]) => MethodTypes[M]["result"] | Promise<MethodTypes[M]["result"]>)
      | undefined;
    if (!handler) {
      throw mockError(`Mock host chưa hỗ trợ ${method}`, { code: "capability_not_negotiated" }, -32002);
    }
    return handler(params);
  };

  return {
    mode: "mock",
    call,
    subscribe(onUpdate) {
      state.subscribers.add(onUpdate);
      return () => state.subscribers.delete(onUpdate);
    },
    async pickFolder() {
      return FIXTURE_ROOT;
    },
    async gatewayDiagnostics() {
      return mockGatewayDiagnostics(state);
    },
    async gatewayClearQuarantine(provider_id: string) {
      state.gatewayQuarantines.delete(provider_id);
      return { cleared: true };
    },
  };
}

export { MOCK_MARKER };
