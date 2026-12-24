/**
 * Runs the real host on a throwaway profile and workspace. The provider comes
 * from a catalog file and the workspace is registered through protocol v3 on
 * stdio; the suite then talks v4 to the dev port of a second run.
 */
import { mkdtemp, mkdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { createClient } from "../../../src";
import type { Transport } from "../../../src/transport";
import { devTransport } from "../../../src/transports/dev";
import type { OpenHost } from "../suite";
import { MODEL_IDS, ORCH_SETUP_PROMPT, PROVIDER_ID, startModelServer } from "./model";

export const START_MS = 30_000;
const STOP_MS = 5_000;

const HOST_ENV = {
  ...process.env,
  // Keeps the host away from the Windows Credential Manager and local hardware.
  WINDAGENT_TEST_CREDENTIALS: "memory",
  WINDAGENT_TEST_OLLAMA_BASE: "http://127.0.0.1:1",
  WINDAGENT_TEST_DISABLE_GPU_PROBE: "1",
  // Never reach the real ACP registry from a test; a refused port fails fast.
  WINDAGENT_ACP_REGISTRY_URL: "http://127.0.0.1:1/registry.json",
};

export const spawnHost = (binary: string, profile: string, extra: string[]) =>
  Bun.spawn([binary, "--profile", "dev", "--profile-root", profile, ...extra], {
    env: HOST_ENV,
    stdin: "pipe",
    stdout: "pipe",
    stderr: "ignore",
    windowsHide: true,
  });

type Host = ReturnType<typeof spawnHost>;

export interface DevTarget {
  url: string;
  token: string;
}

/** Reads the first line of the dev port: its address and token. */
export async function devTarget(host: Host): Promise<DevTarget> {
  const reader = host.stdout.getReader();
  const buffered = { bytes: Buffer.alloc(0) };
  try {
    const line = await within(
      read(reader, buffered, () => {
        const end = buffered.bytes.indexOf("\n");
        return end < 0 ? undefined : buffered.bytes.subarray(0, end).toString();
      }),
      START_MS,
      "in địa chỉ cổng dev",
    );
    return JSON.parse(line) as DevTarget;
  } finally {
    reader.releaseLock();
  }
}

/** Why the suite cannot run against this file, or nothing if it can. */
export async function unusable(binary: string): Promise<string | undefined> {
  if (!(await Bun.file(binary).exists())) {
    return `không thấy ${binary}; chạy "bun run test:contract" hoặc đặt WINDAGENT_HOST_BIN`;
  }
  const help = Bun.spawn([binary, "--help"], { stdout: "pipe", windowsHide: true });
  const usage = await new Response(help.stdout).text();
  return usage.includes("--dev-api")
    ? undefined
    : `${binary} không có --dev-api (bản release, hoặc build trước khi host nói API v4)`;
}

async function within<T>(promise: Promise<T>, ms: number, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`host quá ${ms} ms: ${what}`)), ms);
  });
  try {
    return await Promise.race([promise, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** Closing stdin is how the host is asked to stop. */
export async function stop(host: Host): Promise<void> {
  try {
    await host.stdin.end();
    await within(host.exited, STOP_MS, "tự dừng");
  } catch {
    host.kill();
    await host.exited;
  }
}

/** Reads until `take` finds what it wants in the output so far. */
async function read<T>(
  reader: ReadableStreamDefaultReader<Uint8Array>,
  buffered: { bytes: Buffer },
  take: () => T | undefined,
): Promise<T> {
  for (;;) {
    const found = take();
    if (found !== undefined) return found;
    const { value, done } = await reader.read();
    if (done) throw new Error("host dừng trước khi trả lời");
    buffered.bytes = Buffer.concat([buffered.bytes, value]);
  }
}

/** Opens the workspace with protocol v3 and returns the id it keeps. */
export async function register(
  binary: string,
  profile: string,
  path: string,
  options: { checkpointTurn?: boolean } = {},
): Promise<string> {
  const host = spawnHost(binary, profile, []);
  const reader = host.stdout.getReader();
  const buffered = { bytes: Buffer.alloc(0) };
  const nextFrame = () => {
    const { bytes } = buffered;
    if (bytes.length < 4 || bytes.length < 4 + bytes.readUInt32LE(0)) return undefined;
    const end = 4 + bytes.readUInt32LE(0);
    buffered.bytes = bytes.subarray(end);
    return JSON.parse(bytes.subarray(4, end).toString()) as {
      id?: number;
      method?: string;
      params?: Record<string, unknown>;
      result?: Record<string, unknown>;
      error?: unknown;
    };
  };
  let id = 0;
  const request = async (method: string, params: unknown) => {
    id += 1;
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    const length = Buffer.alloc(4);
    length.writeUInt32LE(body.length);
    host.stdin.write(Buffer.concat([length, body]));
    await host.stdin.flush();
    for (;;) {
      const frame = await within(read(reader, buffered, nextFrame), START_MS, method);
      if (frame.id !== id) continue;
      if (frame.error) throw new Error(`${method}: ${JSON.stringify(frame.error)}`);
      return frame.result ?? {};
    }
  };
  try {
    await request("initialize", {
      protocol_versions: [3],
      client_info: { name: "contract", version: "0.1.0" },
      requested_capabilities: ["workspace", "settings", "session", "models", "permission", "checkpoint"],
    });
    const { workspace_id } = await request("workspace/open", { path });
    if (typeof workspace_id !== "string") throw new Error("workspace/open không trả id");
    if (options.checkpointTurn) {
      const created = await request("session/new", {
        workspace_id,
        model_ref: { provider_id: "mock", model_id: "mock" },
      });
      const session_id = created["session_id"];
      if (typeof session_id !== "string") throw new Error("session/new không trả id");
      const prompted = await request("session/prompt", {
        session_id,
        client_request_id: "contract-checkpoint-setup",
        content: [{ type: "text", text: "CONTRACT_CHECKPOINT" }],
      });
      const turn_id = prompted["turn_id"];
      // The turn-end checkpoint is captured right after the turn completes;
      // wait for both before stopping this host.
      const deadline = Date.now() + START_MS;
      let completed = false;
      let endCheckpoint = false;
      while (!completed || !endCheckpoint) {
        const left = deadline - Date.now();
        if (left <= 0) throw new Error("setup checkpoint: turn hoặc checkpoint quá hạn");
        const frame = await within(read(reader, buffered, nextFrame), left, "turn setup");
        const update = frame.params?.["update"] as Record<string, unknown> | undefined;
        if (frame.method !== "session/update" || frame.params?.["session_id"] !== session_id) {
          continue;
        }
        if (update?.["type"] === "turn_completed" && update?.["turn_id"] === turn_id) {
          completed = true;
        }
        if (
          update?.["type"] === "checkpoint_created" &&
          update?.["kind"] === "turn_end" &&
          update?.["turn_id"] === turn_id
        ) {
          endCheckpoint = true;
        }
      }
    }
    return workspace_id;
  } finally {
    reader.releaseLock();
    await stop(host);
  }
}

async function git(cwd: string, ...args: string[]): Promise<void> {
  const run = Bun.spawn(
    ["git", "-c", "user.name=contract", "-c", "user.email=contract@example.invalid", ...args],
    { cwd, stdout: "ignore", stderr: "pipe", windowsHide: true },
  );
  const errors = await new Response(run.stderr).text();
  if ((await run.exited) !== 0) throw new Error(`git ${args[0]}: ${errors}`);
}

/** A repository whose remote is a bare one beside it, so pushing is harmless. */
export async function makeWorkspace(root: string): Promise<string> {
  const remote = join(root, "remote.git");
  const workspace = join(root, "workspace");
  await mkdir(remote);
  await git(remote, "init", "--bare", "--quiet");
  await Bun.write(join(workspace, "README.md"), "# Dự án thử\n");
  await Bun.write(join(workspace, "src", "lib.rs"), "pub fn answer() -> u32 {\n    42\n}\n");
  await Bun.write(join(workspace, ".env"), "DEMO_MODE=1\n");
  await git(workspace, "init", "--quiet", "--initial-branch=main");
  await git(workspace, "config", "user.name", "contract");
  await git(workspace, "config", "user.email", "contract@example.invalid");
  await git(workspace, "config", "commit.gpgsign", "false");
  await git(workspace, "add", ".");
  await git(workspace, "commit", "--quiet", "-m", "init");
  await git(workspace, "remote", "add", "origin", remote);
  await git(workspace, "push", "--quiet", "-u", "origin", "main");
  await git(workspace, "commit", "--quiet", "--allow-empty", "-m", "chờ đẩy");
  // A staged change, so that a commit flow starts the same way on the mock.
  await Bun.write(join(workspace, "src", "lib.rs"), "pub fn answer() -> u32 {\n    43\n}\n");
  await git(workspace, "add", "src/lib.rs");
  return workspace;
}

export async function writeProfile(
  profile: string,
  baseUrl: string,
  orchestration = false,
): Promise<void> {
  const provider = {
    id: PROVIDER_ID,
    name: "Model giả",
    protocol: "openai_chat",
    base_url: baseUrl,
    auth: "none",
    include_usage: false,
  };
  const models = MODEL_IDS.map((model_id) => ({
    provider_id: PROVIDER_ID,
    model_id,
    display_name: model_id,
    context_window: 128_000,
    max_output_tokens: 4096,
    supports_tools: true,
    supports_reasoning: false,
  }));
  await Bun.write(
    join(profile, "catalog", "models.user.json"),
    JSON.stringify({ providers: [provider], models }),
  );
  await Bun.write(
    join(profile, "config", "settings.json"),
    JSON.stringify({
      max_steps: 200,
      command_timeout_s: 120,
      external_agents: [],
      acp_agents: [],
      // No virtual machines, a question before each command, both models usable.
      default_execution: "host",
      host_permission_mode: "ask",
      enabled_paid_models: MODEL_IDS.map((model_id) => ({ provider_id: PROVIDER_ID, model_id })),
      hooks: {
        profile_hooks: [{ event: "PreToolUse", type: "command", command: "echo mau" }],
      },
      ...(orchestration && {
        orchestration: {
          enabled: true,
          circuit_breaker_failures: 3,
          max_depth: 2,
          max_parallel_workers: 4,
          min_free_disk_gb: 0,
          coordinator_can_approve: true,
          external_workers_enabled: false,
          worker_desktop: false,
        },
      }),
    }),
  );
}

/**
 * Plans a run with two workers through the fake coordinator, so the suite has
 * something to manage. Runs in the dev host that serves the suite.
 */
async function seedOrchestration(url: string, token: string, workspaceId: string): Promise<void> {
  const api = createClient(devTransport({ url, token }));
  try {
    await api.connect({ client: { name: "contract-seed", version: "1" } });
    const created = await api.session.create({
      workspace_id: workspaceId,
      model_ref: { provider_id: PROVIDER_ID, model_id: MODEL_IDS[0] },
      permission: "auto",
      mode: "orchestrate",
    });
    const session_id = created.session.session_id;
    await api.turn.start({
      session_id,
      content: [{ type: "text", text: ORCH_SETUP_PROMPT }],
    });
    const end = Date.now() + 15_000;
    for (;;) {
      const { items } = await api.orchestration.run.list({ workspace_id: workspaceId });
      const run_id = items[0]?.run_id;
      if (run_id) {
        const snapshot = await api.orchestration.run.get({ run_id });
        const workers = snapshot.tasks.flatMap((task) => task.workers);
        if (workers.length >= 2 && workers.every((worker) => worker.state === "running")) {
          return;
        }
      }
      if (Date.now() > end) throw new Error("host không dựng được lần điều phối hai worker");
      await Bun.sleep(50);
    }
  } finally {
    api.close();
  }
}

export const openHost =
  (binary: string): OpenHost =>
  async (need) => {
    const root = await mkdtemp(join(tmpdir(), "wa-contract-"));
    const profile = join(root, "profile");
    const model = startModelServer();
    let host: Host | undefined;
    let target: DevTarget | undefined;
    // Each open uses the dev port of the host running now, also after a restart.
    const transport: Transport = {
      open: async (handlers) => {
        if (!target) throw new Error("Host chưa sẵn sàng.");
        return devTransport(target).open(handlers);
      },
    };
    const cleanup = async () => {
      if (host) await stop(host);
      model.stop();
      // Windows lets go of the files of a finished process a moment later.
      await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    };
    const restart = async (): Promise<void> => {
      if (host) await stop(host);
      host = spawnHost(binary, profile, ["--dev-api", "0"]);
      target = await devTarget(host);
    };
    try {
      const orchestration = need === "orchestration" || need === "run";
      await writeProfile(profile, model.baseUrl, orchestration);
      const workspaceId = await register(binary, profile, await makeWorkspace(root), {
        checkpointTurn: need === "checkpoint",
      });
      host = spawnHost(binary, profile, ["--dev-api", "0"]);
      target = await devTarget(host);
      if (need === "orchestration") {
        await within(
          seedOrchestration(target.url, target.token, workspaceId),
          START_MS,
          "dựng lần điều phối",
        );
      }
      return {
        transport,
        workspaceId,
        modelRef: { provider_id: PROVIDER_ID, model_id: MODEL_IDS[0] },
        restart,
        cleanup,
      };
    } catch (error) {
      await cleanup();
      throw error;
    }
  };
