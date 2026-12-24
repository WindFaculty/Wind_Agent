/**
 * Skills and MCP servers of the mock host. Changes go out on topic `extension`.
 * A skill or server returned here never carries a secret value: only whether
 * one is stored.
 */
import type {
  Agent,
  ExtensionEvent,
  ExternalAgent,
  Hook,
  McpServer,
  McpServerInput,
  McpVar,
  Skill,
  SkillBinding,
  SkillSource,
  SkillVersion,
} from "../../generated/types";
import { MockError, apiError, fail, invalid } from "../fail";
import type { Handlers, MockHost } from "../server";
import { MOCK_WORKSPACE_ID } from "../state";
import { digest } from "./file";

/** Higher precedence first: a lower source with the same name is shadowed. */
const PRECEDENCE: readonly SkillSource[] = [
  "workspace_agents",
  "workspace_claude",
  "profile",
  "bundled",
];

/** Same wording as the real host for an unusable skill address. */
const SKILL_URL_HINT =
  "Địa chỉ skill phải là liên kết https:// trỏ tới kho Git (ví dụ https://github.com/to-chuc/skill.git).";
const SKILL_DOWNLOAD_FAILED = "Không tải được skill từ địa chỉ này.";

/** Mirrors the host's `validate_source_url(url, false)`. */
function skillSourceUrlValid(raw: string): boolean {
  if (!raw || raw.startsWith("-") || /[\u0000-\u001f\u007f-\u009f\s]/.test(raw)) return false;
  if (!raw.startsWith("https://")) return false;
  const rest = raw.slice("https://".length);
  return rest.length > 0 && !rest.startsWith("/");
}

/** Addresses the mock host pretends cannot be downloaded from. */
function skillSourceUnreachable(raw: string): boolean {
  try {
    const host = new URL(raw).hostname.toLowerCase();
    return (
      host === "localhost" ||
      host === "127.0.0.1" ||
      host === "::1" ||
      host === "[::1]" ||
      host.endsWith(".invalid")
    );
  } catch {
    return false;
  }
}

interface Staged {
  name: string;
  description: string;
  content: string;
}

interface SavedVersion {
  version: SkillVersion;
  description: string;
  body: string;
}

interface State {
  skills: Skill[];
  servers: McpServer[];
  staged: Map<string, Staged>;
  /** Oldest first, as recorded. */
  versions: Map<string, SavedVersion[]>;
  heads: Map<string, string>;
  bindings: Map<string, SkillBinding>;
  hooks: Hook[];
  external: ExternalAgent[];
  agents: Agent[];
}

const states = new WeakMap<MockHost, State>();

const skill = (
  name: string,
  source: SkillSource,
  description: string,
  extra: Partial<Skill> = {},
): Skill => ({
  name,
  source,
  description,
  enabled: true,
  shadowed: false,
  path: `skills/${name}/SKILL.md`,
  ...extra,
});

function stateOf(host: MockHost): State {
  let state = states.get(host);
  if (!state) {
    state = {
      staged: new Map(),
      versions: new Map(),
      heads: new Map(),
      bindings: new Map(),
      hooks: [
        {
          hook_id: "mau-hook-profile",
          event: "PreToolUse",
          command: "echo mau",
          source: "profile",
          approved: true,
          hash: "hash-mau-hook-profile",
          enabled: true,
          on_failure: "ignore",
          scripts: [],
          warnings: [],
        },
      ],
      external: [
        {
          agent_id: "opencode",
          name: "opencode",
          source: "preset",
          command: "opencode",
          enabled: true,
          probed: false,
        },
        {
          agent_id: "agy",
          name: "agy",
          source: "preset",
          command: "agy",
          enabled: false,
          probed: false,
        },
      ],
      agents: [],
      skills: [
        skill("viet-tai-lieu", "workspace_agents", "Viết và kiểm tra trang tài liệu HTML của dự án."),
        skill("kiem-tra-giao-dien", "profile", "Mở trang ở nhiều cỡ màn hình, chụp ảnh và tìm chỗ tràn."),
        skill("tom-tat-hop", "profile", "Tóm tắt biên bản họp thành việc cần làm.", { enabled: false }),
        skill("viet-tai-lieu", "bundled", "Viết tài liệu nói chung."),
      ],
      servers: [
        {
          server_id: "context7",
          enabled: true,
          state: "ready",
          revision: 1,
          tool_count: 2,
          read_only_tools: 2,
          ask_tools: 0,
          transport: { type: "stdio", command: "npx", args: ["-y", "@upstash/context7-mcp"], env: [] },
        },
        {
          server_id: "figma",
          enabled: true,
          state: "needs_auth",
          revision: 1,
          tool_count: 0,
          read_only_tools: 0,
          ask_tools: 0,
          transport: { type: "http", url: "https://mcp.figma.com/mcp", headers: [] },
        },
        {
          server_id: "postgres",
          enabled: true,
          state: "failed",
          error: "Không nối được cơ sở dữ liệu ở cổng 5432.",
          revision: 1,
          tool_count: 0,
          read_only_tools: 0,
          ask_tools: 0,
          transport: {
            type: "stdio",
            command: "postgres-mcp",
            args: [],
            env: [{ name: "PG_URL", has_value: true }],
          },
        },
      ],
    };
    states.set(host, state);
  }
  return state;
}

const publish = (host: MockHost, event: ExtensionEvent): void => {
  host.bus.publish("extension", event);
};

/** Marks every skill another source of the same name takes precedence over. */
function refreshShadowed(skills: Skill[]): void {
  for (const entry of skills) {
    const rank = PRECEDENCE.indexOf(entry.source);
    entry.shadowed = skills.some(
      (other) => other.name === entry.name && PRECEDENCE.indexOf(other.source) < rank,
    );
  }
}

function orderedSkills(state: State): Skill[] {
  refreshShadowed(state.skills);
  return [...state.skills].sort(
    (a, b) =>
      PRECEDENCE.indexOf(a.source) - PRECEDENCE.indexOf(b.source) ||
      a.name.localeCompare(b.name, "en"),
  );
}

function profileSkill(state: State, name: string): Skill | undefined {
  return state.skills.find((entry) => entry.name === name && entry.source === "profile");
}

function recordVersion(
  host: MockHost,
  state: State,
  name: string,
  description: string,
  body: string,
  content: string,
  note: string,
): SkillVersion {
  const version = digest(content);
  let versions = state.versions.get(name);
  if (!versions) state.versions.set(name, (versions = []));
  let saved = versions.find((entry) => entry.version.version === version);
  if (!saved) {
    saved = {
      version: { name, version, created_ms: host.store.now(), note },
      description,
      body,
    };
    versions.push(saved);
  }
  state.heads.set(name, version);
  return saved.version;
}

function versionsOf(state: State, name: string): SavedVersion[] {
  const versions = [...(state.versions.get(name) ?? [])];
  return versions.reverse().sort((a, b) => b.version.created_ms - a.version.created_ms);
}

function changeServer(host: MockHost, server_id: string, change: Partial<McpServer>): McpServer {
  const state = stateOf(host);
  const at = state.servers.findIndex((server) => server.server_id === server_id);
  const old = state.servers[at];
  if (!old) fail("not_found", "Không tìm thấy server MCP.");
  const next: McpServer = {
    server_id: old.server_id,
    transport: old.transport,
    enabled: old.enabled,
    ...(old.timeouts !== undefined && { timeouts: old.timeouts }),
    state: change.state ?? old.state,
    ...(old.protocol_version !== undefined && { protocol_version: old.protocol_version }),
    tool_count: change.tool_count ?? old.tool_count,
    read_only_tools: change.read_only_tools ?? old.read_only_tools,
    ask_tools: change.ask_tools ?? old.ask_tools,
    ...(change.error !== undefined && { error: change.error }),
    revision: old.revision + 1,
  };
  state.servers[at] = next;
  publish(host, { type: "mcp.updated", data: next });
  return next;
}

function saveServer(
  host: MockHost,
  input: McpServerInput,
  secrets: Record<string, string> = {},
): McpServer {
  if (!input.server_id.trim()) invalid("server.server_id", "Mã server không được để trống.");
  const state = stateOf(host);
  const at = state.servers.findIndex((server) => server.server_id === input.server_id);
  const old = state.servers[at];
  const known: McpVar[] = old
    ? old.transport.type === "http"
      ? old.transport.headers
      : old.transport.env
    : [];
  const vars = (names: string[]): McpVar[] =>
    names.map((name) => ({
      name,
      has_value: name in secrets || known.some((entry) => entry.name === name && entry.has_value),
    }));
  const next: McpServer = {
    server_id: input.server_id,
    enabled: input.enabled,
    ...(input.timeouts !== undefined && { timeouts: input.timeouts }),
    state: input.enabled ? "ready" : "disabled",
    tool_count: input.enabled ? 3 : 0,
    read_only_tools: input.enabled ? 2 : 0,
    ask_tools: input.enabled ? 1 : 0,
    transport:
      input.transport.type === "http"
        ? { ...input.transport, headers: vars(input.transport.headers) }
        : { ...input.transport, env: vars(input.transport.env) },
    revision: old ? old.revision + 1 : 1,
  };
  if (at >= 0) state.servers[at] = next;
  else state.servers.push(next);
  publish(host, { type: "mcp.updated", data: next });
  return next;
}

export const extensionHandlers = {
  "skill.list": (_, { host }) => ({
    items: orderedSkills(stateOf(host)),
    watermark: host.bus.watermark("extension"),
  }),
  "skill.enabled.set": ({ name, source, enabled, workspace_id }, { host }) => {
    const state = stateOf(host);
    const old = state.skills.find((entry) => entry.name === name && entry.source === source);
    if (!old) fail("not_found", "Không tìm thấy skill.");
    const next = { ...old, enabled };
    state.skills[state.skills.indexOf(old)] = next;
    refreshShadowed(state.skills);
    publish(host, {
      type: "skill.updated",
      data: { skill: next, workspace_id: workspace_id ?? MOCK_WORKSPACE_ID },
    });
    return next;
  },
  "skill.upsert": ({ name: rawName, description, body }, { host }) => {
    const name = rawName.trim();
    if (!name) invalid("name", "Tên skill không được để trống.");
    const state = stateOf(host);
    const existing = profileSkill(state, name);
    if (existing) {
      existing.description = description;
    } else {
      state.skills.push(skill(name, "profile", description));
    }
    const current = profileSkill(state, name) as Skill;
    refreshShadowed(state.skills);
    const content = `# ${name}\n\n${description}\n\n${body}\n`;
    const version = recordVersion(host, state, name, description, body, content, "upsert");
    publish(host, {
      type: "skill.updated",
      data: { skill: current, workspace_id: MOCK_WORKSPACE_ID },
    });
    return version;
  },
  "skill.remove": ({ name }, { host }) => {
    const state = stateOf(host);
    const existing = profileSkill(state, name);
    if (!existing) fail("not_found", "Không tìm thấy skill.");
    state.skills = state.skills.filter((entry) => !(entry.name === name && entry.source === "profile"));
    refreshShadowed(state.skills);
    publish(host, {
      type: "skill.removed",
      data: { name, source: "profile", workspace_id: MOCK_WORKSPACE_ID },
    });
    return {};
  },
  "skill.install.start": ({ source_url }, { host }) => {
    if (!skillSourceUrlValid(source_url)) {
      invalid("source_url", SKILL_URL_HINT);
    }
    const job_id = host.jobs.start("skill.install.start", "Tải skill", () => {
      if (skillSourceUnreachable(source_url)) {
        throw new MockError(apiError("download_failed", SKILL_DOWNLOAD_FAILED));
      }
      const name = source_url.split("/").filter(Boolean).at(-1)?.replace(/\.(zip|git)$/, "") ?? "skill";
      const staging_id = host.store.id("stg");
      const description = "Skill tải về từ địa chỉ đã nhập.";
      stateOf(host).staged.set(staging_id, {
        name,
        description,
        content: `# ${name}\n\n${description}\n`,
      });
      return {
        staging_id,
        name,
        description,
        existing: profileSkill(stateOf(host), name) !== undefined,
        files: [
          { path: "SKILL.md", size: 1_840, binary: false, script: false, content: `# ${name}` },
          { path: "scripts/chay.py", size: 960, binary: false, script: true, content: "print('xin chào')" },
        ],
      };
    });
    return { job_id };
  },
  "skill.install.confirm": ({ staging_id, replace }, { host }) => {
    const state = stateOf(host);
    const staged = state.staged.get(staging_id);
    if (!staged) fail("not_found", "Bản tải về không còn, tải lại rồi thử tiếp.");
    const existing = profileSkill(state, staged.name);
    if (existing && !replace) fail("already_exists", "Đã có skill cùng tên.");
    if (existing) {
      existing.description = staged.description;
    } else {
      state.skills.push(skill(staged.name, "profile", staged.description));
    }
    const current = profileSkill(state, staged.name) as Skill;
    refreshShadowed(state.skills);
    recordVersion(host, state, staged.name, staged.description, staged.content, staged.content, "install");
    state.staged.delete(staging_id);
    publish(host, {
      type: "skill.updated",
      data: { skill: current, workspace_id: MOCK_WORKSPACE_ID },
    });
    return current;
  },
  "skill.version.list": ({ name }, { host }) => {
    if (!name.trim()) invalid("name", "Tên skill không được để trống.");
    return { items: versionsOf(stateOf(host), name).map((entry) => entry.version) };
  },
  "skill.version.restore": ({ name, version, expected_version }, { host }) => {
    if (!name.trim()) invalid("name", "Tên skill không được để trống.");
    const state = stateOf(host);
    const saved = state.versions.get(name)?.find((entry) => entry.version.version === version);
    if (!saved) fail("not_found", "Không tìm thấy phiên bản skill này.");
    const current = profileSkill(state, name);
    if (!current) fail("not_found", "Không tìm thấy skill.");
    const head = state.heads.get(name);
    if (head !== expected_version) {
      fail("conflict", "Phiên bản đầu của skill đã đổi. Đọc lại rồi thử tiếp.");
    }
    current.description = saved.description;
    state.heads.set(name, version);
    publish(host, {
      type: "skill.updated",
      data: { skill: current, workspace_id: MOCK_WORKSPACE_ID },
    });
    return saved.version;
  },
  "skill.binding.set": ({ employee_id, skill: name, version, override_reason }, { host }) => {
    if (!employee_id.trim()) invalid("employee_id", "Mã nhân viên không được để trống.");
    if (!name.trim()) invalid("skill", "Tên skill không được để trống.");
    if (!override_reason?.trim()) {
      invalid("override_reason", "Chưa có eval run đạt; cần ghi lý do vượt.");
    }
    const state = stateOf(host);
    if (!state.versions.get(name)?.some((entry) => entry.version.version === version)) {
      fail("not_found", "Không tìm thấy phiên bản skill này.");
    }
    const binding: SkillBinding = {
      employee_id,
      skill: name,
      version,
      override_reason,
    };
    state.bindings.set(`${employee_id}\u0000${name}`, binding);
    return binding;
  },
  "mcp.list": (_, { host }) => ({
    items: stateOf(host).servers,
    watermark: host.bus.watermark("extension"),
  }),
  "mcp.upsert": ({ server, secrets, expected_revision }, { host }) => {
    const old = stateOf(host).servers.find((entry) => entry.server_id === server.server_id);
    if (old && expected_revision !== undefined && old.revision !== expected_revision) {
      fail("conflict", "Server này đã thay đổi. Mở lại rồi thử tiếp.", {
        current_revision: old.revision,
      });
    }
    return saveServer(host, server, secrets);
  },
  "mcp.remove": ({ server_id }, { host }) => {
    const state = stateOf(host);
    if (!state.servers.some((server) => server.server_id === server_id)) {
      fail("not_found", "Không tìm thấy server MCP.");
    }
    state.servers = state.servers.filter((server) => server.server_id !== server_id);
    publish(host, { type: "mcp.removed", data: { server_id } });
    return {};
  },
  "mcp.import": ({ config_json }, { host }) => {
    type Imported = {
      command?: string;
      args?: string[];
      env?: Record<string, string>;
      url?: string;
      headers?: Record<string, string>;
    };
    let entries: [string, Imported][];
    try {
      const parsed = JSON.parse(config_json) as { mcpServers?: Record<string, Imported> } | null;
      if (!parsed || typeof parsed.mcpServers !== "object" || parsed.mcpServers === null) {
        throw new Error("missing mcpServers");
      }
      entries = Object.entries(parsed.mcpServers);
    } catch {
      invalid("config_json", "Cấu hình không phải JSON có mục mcpServers.");
    }
    if (entries.length === 0) invalid("config_json", "Cấu hình không có server nào.");
    return {
      servers: entries.map(([raw_id, { command, args = [], env = {}, url, headers = {} }]) => {
        const server_id = raw_id
          .trim()
          .toLowerCase()
          .replace(/[^a-z0-9._-]/g, "-")
          .replace(/^-+|-+$/g, "")
          .slice(0, 48);
        if (!server_id) invalid("config_json", "Tên server MCP không hợp lệ.");
        return saveServer(
          host,
          {
            server_id,
            enabled: false,
            transport: url
              ? { type: "http", url, headers: Object.keys(headers) }
              : { type: "stdio", command: command ?? "", args, env: Object.keys(env) },
          },
          url ? headers : env,
        );
      }),
    };
  },
  "mcp.login": ({ server_id }, { host }) =>
    changeServer(host, server_id, { state: "ready", tool_count: 8, read_only_tools: 5, ask_tools: 3 }),
  "mcp.logout": ({ server_id }, { host }) =>
    changeServer(host, server_id, { state: "needs_auth", tool_count: 0, read_only_tools: 0, ask_tools: 0 }),
  "mcp.restart": ({ server_id }, { host }) =>
    changeServer(host, server_id, { state: "ready", tool_count: 4, read_only_tools: 3, ask_tools: 1 }),
  "hook.list": (_, { host }) => ({
    items: stateOf(host).hooks.map((hook) => ({ ...hook })),
    warnings: [],
    watermark: host.bus.watermark("extension"),
  }),
  "hook.approve": ({ workspace_id, hook_id, approved_hash }, { host }) => {
    const state = stateOf(host);
    const hook = state.hooks.find((entry) => entry.hook_id === hook_id);
    if (!hook) fail("not_found", "Không tìm thấy hook.");
    if (hook.hash !== approved_hash) {
      fail("conflict", "Hook đã thay đổi. Đọc lại rồi thử tiếp.");
    }
    hook.approved = true;
    if (hook.source === "workspace") hook.approved_hash = approved_hash;
    const next = { ...hook };
    publish(host, {
      type: "hook.updated",
      data: {
        ...(next.source !== "profile" && workspace_id !== undefined && { workspace_id }),
        hook: next,
      },
    });
    return next;
  },
  "hook.enabled.set": ({ workspace_id, hook_id, enabled }, { host }) => {
    const state = stateOf(host);
    const hook = state.hooks.find((entry) => entry.hook_id === hook_id);
    if (!hook) fail("not_found", "Không tìm thấy hook.");
    hook.enabled = enabled;
    const next = { ...hook };
    publish(host, {
      type: "hook.updated",
      data: {
        ...(next.source !== "profile" && workspace_id !== undefined && { workspace_id }),
        hook: next,
      },
    });
    return next;
  },
  "agent.list": (_, { host }) => ({
    items: stateOf(host).agents.map((agent) => ({ ...agent })),
    watermark: host.bus.watermark("extension"),
  }),
  "agent.registry.list": () => ({ items: [], stale: false }),
  "agent.external.list": (_, { host }) => ({
    items: stateOf(host).external.map((agent) => ({ ...agent })),
    watermark: host.bus.watermark("extension"),
  }),
  "agent.external.probe": ({ agent_id }, { host }) => {
    const state = stateOf(host);
    const agent = state.external.find((entry) => entry.agent_id === agent_id);
    if (!agent) fail("not_found", "Không tìm thấy agent ngoài này.");
    agent.probed = true;
    const next = { ...agent };
    publish(host, { type: "agent.external.updated", data: next });
    return { agent: next, reachable: true, capabilities: [] };
  },
} satisfies Handlers;
