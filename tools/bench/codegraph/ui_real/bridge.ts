/**
 * Dev harness for the code map UI against the real runtime host (CG9b).
 *
 * Serves the built desktop frontend on 127.0.0.1, spawns the real
 * `windagent-runtime-host` on stdio and bridges JSON-RPC + notifications over
 * loopback WebSocket/HTTP guarded by a random token. An injected script fakes
 * the small slice of Tauri the frontend uses (`__TAURI_INTERNALS__`).
 *
 * Nothing here is part of the release build.
 */

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve, sep } from "node:path";

export interface BridgeOptions {
  hostBin: string;
  profileRoot: string;
  /** Folder returned by the fake `pick_folder` command. */
  pickFolder: string;
  /** Built frontend directory (apps/desktop/dist). */
  dist: string;
  /** 0 picks a free port. */
  port?: number;
  /** Where host stderr goes (defaults to <profileRoot>/../host-stderr.log). */
  logFile?: string;
  capabilities?: string[];
}

export interface RpcRecord {
  method: string;
  startedMs: number;
  durationMs: number;
  ok: boolean;
  error?: string;
}

export interface BridgeHandle {
  url: string;
  wsUrl: string;
  token: string;
  port: number;
  hostPid: number;
  capabilities: string[];
  rpcLog: RpcRecord[];
  rpc(method: string, params?: unknown): Promise<unknown>;
  close(): Promise<void>;
}

interface Pending {
  resolve(value: unknown): void;
  reject(error: BridgeError): void;
  timer: ReturnType<typeof setTimeout>;
}

export interface BridgeError {
  code: number;
  message: string;
  data?: unknown;
}

const DEFAULT_CAPABILITIES = [
  "workspace", "fs", "session", "permission", "changeset", "models", "credentials",
  "usage", "settings", "agents", "blob", "browser", "skills", "mcp", "hooks",
  "memory", "checkpoint", "lsp", "schedules", "runs", "acp", "vm", "assistant",
  "orch", "codegraph",
];

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".wasm": "application/wasm",
  ".png": "image/png",
  ".ico": "image/x-icon",
};

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
  if (a.length === 0) return b;
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}

function frame(payload: unknown): Uint8Array {
  const body = new TextEncoder().encode(JSON.stringify(payload));
  const out = new Uint8Array(4 + body.length);
  new DataView(out.buffer).setUint32(0, body.length, true);
  out.set(body, 4);
  return out;
}

function randomToken(): string {
  const bytes = new Uint8Array(24);
  crypto.getRandomValues(bytes);
  return [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** One runtime-host child on framed stdio JSON-RPC. */
class HostProcess {
  readonly child: ReturnType<typeof Bun.spawn>;
  readonly pid: number;
  #nextId = 1;
  #pending = new Map<number, Pending>();
  #writeChain: Promise<void> = Promise.resolve();
  #closed = false;
  #onNotification: (method: string, params: unknown) => void;
  #stderr: ReturnType<typeof Bun.file>["writer"] | null = null;

  constructor(hostBin: string, profileRoot: string, logFile: string, onNotification: (m: string, p: unknown) => void) {
    this.#onNotification = onNotification;
    const stderrPath = logFile;
    mkdirSync(resolve(stderrPath, ".."), { recursive: true });
    this.child = Bun.spawn(
      [hostBin, "--profile", "dev", "--profile-root", profileRoot],
      {
        stdin: "pipe",
        stdout: "pipe",
        stderr: "pipe",
        env: {
          ...process.env,
          WINDAGENT_TEST_DISABLE_GPU_PROBE: "1",
          WINDAGENT_TEST_OLLAMA_BASE: "http://127.0.0.1:1",
        },
      },
    );
    this.pid = this.child.pid;
    this.#stderr = Bun.file(stderrPath).writer();
    void this.#readStdout(this.child.stdout as ReadableStream<Uint8Array>);
    void this.#readStderr(this.child.stderr as ReadableStream<Uint8Array>);
    void this.child.exited.then(() => this.#failAll({ code: -32099, message: "runtime host exited" }));
  }

  async #readStderr(stream: ReadableStream<Uint8Array>): Promise<void> {
    const reader = stream.getReader();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        this.#stderr?.write(value);
      }
    } catch {
      // Host gone.
    }
  }

  async #readStdout(stream: ReadableStream<Uint8Array>): Promise<void> {
    const reader = stream.getReader();
    const decoder = new TextDecoder();
    let buffer = new Uint8Array(0);
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer = concat(buffer, value);
        for (;;) {
          if (buffer.length < 4) break;
          const length = new DataView(buffer.buffer, buffer.byteOffset, 4).getUint32(0, true);
          if (length === 0 || length > 64 * 1024 * 1024) {
            throw new Error(`bad frame length ${length}`);
          }
          if (buffer.length < 4 + length) break;
          const body = buffer.slice(4, 4 + length);
          buffer = buffer.slice(4 + length);
          let message: Record<string, unknown>;
          try {
            message = JSON.parse(decoder.decode(body)) as Record<string, unknown>;
          } catch {
            continue;
          }
          this.#dispatch(message);
        }
      }
    } catch {
      // Stream closed.
    }
    this.#failAll({ code: -32099, message: "runtime host stdout closed" });
  }

  #dispatch(message: Record<string, unknown>): void {
    const id = typeof message.id === "number" ? message.id : undefined;
    if (id !== undefined) {
      const pending = this.#pending.get(id);
      if (!pending) return;
      this.#pending.delete(id);
      clearTimeout(pending.timer);
      if (message.error && typeof message.error === "object") {
        const error = message.error as { code?: number; message?: string; data?: unknown };
        pending.reject({
          code: typeof error.code === "number" ? error.code : -32603,
          message: error.message ?? "host error",
          data: error.data,
        });
      } else {
        pending.resolve(message.result ?? null);
      }
      return;
    }
    if (typeof message.method === "string") {
      this.#onNotification(message.method, message.params ?? null);
    }
  }

  #failAll(error: BridgeError): void {
    this.#closed = true;
    for (const pending of this.#pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.#pending.clear();
  }

  call(method: string, params: unknown, timeoutMs: number): Promise<unknown> {
    if (this.#closed) return Promise.reject(this.#lastError ?? { code: -32099, message: "host closed" });
    const id = this.#nextId++;
    const payload = frame({ jsonrpc: "2.0", id, method, params: params ?? {} });
    return new Promise<unknown>((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        this.#pending.delete(id);
        rejectPromise({ code: -32000, message: `timeout waiting for ${method}` });
      }, timeoutMs);
      this.#pending.set(id, { resolve: resolvePromise, reject: rejectPromise, timer });
      this.#writeChain = this.#writeChain.then(async () => {
        try {
          await this.child.stdin.write(payload);
          await this.child.stdin.flush();
        } catch (error) {
          this.#pending.delete(id);
          clearTimeout(timer);
          rejectPromise({ code: -32099, message: `host stdin write failed: ${String(error)}` });
        }
      });
    });
  }

  #lastError: BridgeError | undefined;

  async close(): Promise<void> {
    try {
      await this.call("shutdown", {}, 3000);
    } catch {
      // Best effort.
    }
    try {
      this.child.kill();
    } catch {
      // Already gone.
    }
    await Promise.race([this.child.exited, Bun.sleep(2000)]);
    try {
      this.child.kill(9);
    } catch {
      // Already gone.
    }
    await this.#stderr?.flush();
    this.#stderr?.end();
  }
}

function bootstrapScript(config: { origin: string; wsOrigin: string; token: string; pickFolder: string }): string {
  const json = JSON.stringify(config).replace(/</g, "\\u003c");
  return `<script>
(function () {
  var cfg = ${json};
  var callbacks = new Map();
  var nextCb = 1;
  window.__WINDAGENT_BRIDGE__ = cfg;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: function () {} };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
    transformCallback: function (cb, once) { var id = nextCb++; callbacks.set(id, { cb: cb, once: !!once }); return id; },
    unregisterCallback: function (id) { callbacks.delete(id); },
    invoke: async function (cmd, args) {
      args = args || {};
      if (cmd === "rpc_call") {
        var response = await fetch(cfg.origin + "/rpc", {
          method: "POST",
          headers: { "content-type": "application/json", "x-bridge-token": cfg.token },
          body: JSON.stringify({ method: args.method, params: args.params })
        });
        var data = await response.json();
        if (!data.ok) throw data.error;
        return data.result;
      }
      if (cmd === "pick_folder") return cfg.pickFolder;
      if (cmd === "subscribe_updates") {
        var ch = args.channel;
        var ref = typeof ch === "string" ? ch : (ch && typeof ch.toJSON === "function" ? ch.toJSON() : JSON.stringify(ch || ""));
        var match = /^__CHANNEL__:(\\d+)$/.exec(String(ref));
        if (!match) return null;
        var cbId = Number(match[1]);
        var ws = new WebSocket(cfg.wsOrigin + "/events?token=" + encodeURIComponent(cfg.token));
        var index = 0;
        ws.onmessage = function (ev) {
          var entry = callbacks.get(cbId);
          if (!entry) return;
          var envelope = JSON.parse(ev.data);
          entry.cb({ index: index++, message: envelope });
        };
        ws.onclose = function () {
          var entry = callbacks.get(cbId);
          if (entry) entry.cb({ index: index++, message: { method: "host/update", params: { update: { type: "host_disconnected" } } } });
        };
        (window.__bridgeSockets = window.__bridgeSockets || []).push(ws);
        return null;
      }
      if (cmd === "plugin:event|listen") return nextCb++;
      if (cmd === "plugin:event|unlisten") return null;
      throw new Error("unsupported Tauri command: " + cmd);
    }
  };
})();
</script>`;
}

export async function startBridge(options: BridgeOptions): Promise<BridgeHandle> {
  const token = randomToken();
  const distRoot = resolve(options.dist);
  const indexHtml = readFileSync(join(distRoot, "index.html"), "utf8");
  const subscribers = new Set<{ send(data: string): void }>();
  const rpcLog: RpcRecord[] = [];

  let server: ReturnType<typeof Bun.serve> | undefined;
  let origin = "";
  let wsOrigin = "";
  const pendingNotifications: string[] = [];

  const forward = (method: string, params: unknown): void => {
    const payload = JSON.stringify({ method, params });
    if (subscribers.size === 0) {
      pendingNotifications.push(payload);
      if (pendingNotifications.length > 200) pendingNotifications.shift();
      return;
    }
    for (const ws of subscribers) {
      try {
        ws.send(payload);
      } catch {
        subscribers.delete(ws);
      }
    }
  };

  const logFile = options.logFile ?? join(resolve(options.profileRoot), "..", "host-stderr.log");
  const host = new HostProcess(options.hostBin, options.profileRoot, logFile, forward);

  const initialized = (await host.call(
    "initialize",
    {
      protocol_versions: [3],
      client_info: { name: "windagent-codegraph-ui-real", version: "0.1.0" },
      requested_capabilities: options.capabilities ?? DEFAULT_CAPABILITIES,
    },
    15_000,
  )) as { capabilities?: string[]; max_frame_bytes?: number };
  const capabilities = initialized.capabilities ?? [];

  const rpc = async (method: string, params: unknown = {}): Promise<unknown> => {
    const startedMs = Date.now();
    try {
      const result = await host.call(method, params, 120_000);
      rpcLog.push({ method, startedMs, durationMs: Date.now() - startedMs, ok: true });
      return result;
    } catch (error) {
      const err = error as BridgeError;
      rpcLog.push({ method, startedMs, durationMs: Date.now() - startedMs, ok: false, error: err?.message });
      throw error;
    }
  };

  const authorized = (req: Request): boolean => {
    const header = req.headers.get("x-bridge-token") ?? "";
    return header.length === token.length && header === token;
  };

  const serveStatic = async (url: URL): Promise<Response> => {
    let relative = decodeURIComponent(url.pathname);
    if (relative === "/" || relative === "/index.html") {
      const html = indexHtml.replace(
        "</head>",
        `${bootstrapScript({ origin, wsOrigin, token, pickFolder: options.pickFolder })}</head>`,
      );
      return new Response(html, { headers: { "content-type": MIME[".html"]! } });
    }
    relative = relative.replace(/^\/+/, "");
    const full = resolve(distRoot, relative);
    if (!full.startsWith(distRoot + sep)) return new Response("forbidden", { status: 403 });
    if (!existsSync(full)) return new Response("not found", { status: 404 });
    const ext = full.slice(full.lastIndexOf("."));
    return new Response(Bun.file(full), {
      headers: { "content-type": MIME[ext] ?? "application/octet-stream" },
    });
  };

  server = Bun.serve({
    hostname: "127.0.0.1",
    port: options.port ?? 0,
    async fetch(req, srv) {
      const url = new URL(req.url);
      if (url.pathname === "/events") {
        if (url.searchParams.get("token") !== token) return new Response("forbidden", { status: 403 });
        if (srv.upgrade(req, { data: { at: Date.now() } })) return undefined as unknown as Response;
        return new Response("upgrade failed", { status: 400 });
      }
      if (url.pathname === "/rpc") {
        if (req.method !== "POST" || !authorized(req)) return new Response("forbidden", { status: 403 });
        let payload: { method?: string; params?: unknown };
        try {
          payload = (await req.json()) as { method?: string; params?: unknown };
        } catch {
          return Response.json({ ok: false, error: { code: -32600, message: "invalid json" } });
        }
        if (typeof payload.method !== "string") {
          return Response.json({ ok: false, error: { code: -32600, message: "missing method" } });
        }
        try {
          const result = await rpc(payload.method, payload.params ?? {});
          return Response.json({ ok: true, result });
        } catch (error) {
          return Response.json({ ok: false, error: error as BridgeError });
        }
      }
      if (url.pathname === "/health") return Response.json({ ok: true, pid: host.pid, capabilities });
      if (req.method !== "GET" && req.method !== "HEAD") return new Response("method not allowed", { status: 405 });
      return serveStatic(url);
    },
    websocket: {
      open(ws) {
        subscribers.add(ws as unknown as { send(data: string): void });
        for (const payload of pendingNotifications) {
          try {
            ws.send(payload);
          } catch {
            break;
          }
        }
        pendingNotifications.length = 0;
      },
      close(ws) {
        subscribers.delete(ws as unknown as { send(data: string): void });
      },
      message() {},
    },
  });

  const port = server.port ?? 0;
  origin = `http://127.0.0.1:${port}`;
  wsOrigin = `ws://127.0.0.1:${port}`;

  return {
    url: origin,
    wsUrl: wsOrigin,
    token,
    port,
    hostPid: host.pid,
    capabilities,
    rpcLog,
    rpc,
    async close() {
      server?.stop(true);
      await host.close();
    },
  };
}

function parseArgs(argv: string[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]!;
    if (!arg.startsWith("--")) continue;
    const key = arg.slice(2);
    const value = argv[i + 1] && !argv[i + 1]!.startsWith("--") ? argv[++i]! : "true";
    out[key] = value;
  }
  return out;
}

if (import.meta.main) {
  const args = parseArgs(process.argv.slice(2));
  const repo = resolve(import.meta.dir, "..", "..", "..", "..");
  const hostBin = args["host-bin"] ?? process.env.WINDAGENT_HOST_BIN ?? join(repo, "target", "release", "windagent-runtime-host.exe");
  const profileRoot = args["profile-root"] ?? join(repo, "..", "..", "data", "agent-research", "code-intel", "tmp", "ui-real", `profile-${Date.now()}`);
  const pickFolder = args.workspace ?? join(repo, "..", "ci-base");
  const dist = args.dist ?? join(repo, "apps", "desktop", "dist");
  const handle = await startBridge({
    hostBin,
    profileRoot,
    pickFolder: resolve(pickFolder),
    dist,
    port: args.port ? Number(args.port) : 0,
    logFile: args["log-file"],
  });
  console.log(JSON.stringify({ ready: true, url: handle.url, token: handle.token, hostPid: handle.hostPid, capabilities: handle.capabilities }));
  writeFileSync(join(resolve(profileRoot), "..", "bridge-ready.json"), JSON.stringify({ url: handle.url, token: handle.token, hostPid: handle.hostPid }));
  const stop = async (): Promise<void> => {
    await handle.close();
    process.exit(0);
  };
  process.on("SIGINT", () => void stop());
  process.on("SIGTERM", () => void stop());
  await new Promise(() => {});
}
