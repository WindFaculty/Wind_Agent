/**
 * M1 acceptance harness: drives the real Tauri desktop app over CDP.
 *
 * The app is an isolated profile (`WINDAGENT_PROFILE_ROOT`) with WebView2
 * remote debugging enabled; Bun's built-in WebSocket speaks CDP directly, so
 * this file has no npm dependencies.
 *
 * Usage as a module:
 *   import { launch, ensureViteServer, stopViteServer } from "./cdp";
 *   const app = await launch({ mode: "dev", profileRoot: "C:\\tmp\\profile" });
 *   await app.cdp.click('[data-testid="recent-open"]');
 *   await app.close();
 *
 * Usage from the CLI (debug helper; closes unless --keep is passed):
 *   bun scripts/m1/cdp.ts --mode dev|release [--profile-root <dir>] [--keep]
 *
 * Launch modes:
 *   dev     target/debug/windagent-desktop.exe built with TAURI_CONFIG from
 *           tauri.dev.conf.json (dev identifier/profile, real Dev keys). The
 *           Vite server on 127.0.0.1:1420 is started on demand.
 *   release target/x86_64-pc-windows-msvc/release/windagent-desktop.exe from
 *           `bun run build` (production profile, no keys needed).
 */

import { existsSync, mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import type { Subprocess } from "bun";

export const repoRoot = resolve(import.meta.dir, "..", "..");
const desktopDir = join(repoRoot, "apps", "desktop");
const targetTriple = "x86_64-pc-windows-msvc";

export type LaunchMode = "dev" | "release";

export interface LaunchOptions {
  mode?: LaunchMode;
  /** Absolute profile directory; defaults to a fresh temp directory. */
  profileRoot?: string;
  /** How long to wait for the WebView2 page target. */
  timeoutMs?: number;
  /** Extra environment variables for the desktop process. */
  env?: Record<string, string>;
  /** Do not start the Vite server for a dev launch (assumes it is running). */
  skipVite?: boolean;
  /** Optional JSONL file receiving every non-screenshot CDP message. */
  trafficPath?: string;
}

export interface CloseReport {
  graceful: boolean;
  method: "window.close" | "wm_close" | "kill";
}

export interface DesktopSession {
  readonly mode: LaunchMode;
  readonly pid: number;
  readonly profileRoot: string;
  readonly pageUrl: string;
  readonly cdp: Cdp;
  /** Epoch milliseconds when the process was spawned. */
  readonly spawnedAt: number;
  /** Epoch milliseconds when the CDP page target appeared. */
  readonly targetSeenAt: number;
  /** Epoch milliseconds when the CDP session was connected. */
  readonly connectedAt: number;
  close(): Promise<CloseReport>;
}

export type CdpValue = unknown;

interface PendingCall {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface CdpMessage {
  id?: number;
  method?: string;
  params?: Record<string, unknown>;
  result?: Record<string, unknown>;
  error?: { code: number; message: string };
}

interface TrafficSink {
  write(chunk: string): unknown;
  flush(): number | Promise<number>;
  end(): unknown;
}

/** One CDP connection to the WebView2 page. */
export class Cdp {
  readonly #ws: WebSocket;
  readonly #pending = new Map<number, PendingCall>();
  readonly #bindings = new Map<string, (payload: unknown) => void>();
  readonly #traffic: TrafficSink | null;
  #nextId = 1;
  #closed = false;

  private constructor(raw: WebSocket, trafficPath?: string) {
    this.#ws = raw;
    this.#traffic = trafficPath ? Bun.file(trafficPath).writer() : null;
    raw.addEventListener("message", (event) => this.#onMessage(String(event.data)));
    raw.addEventListener("close", () => this.#onClose());
    raw.addEventListener("error", () => this.#onClose());
  }

  static async connect(url: string, trafficPath?: string): Promise<Cdp> {
    const socket = new WebSocket(url);
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`CDP WebSocket did not open: ${url}`)), 15_000);
      socket.addEventListener("open", () => {
        clearTimeout(timer);
        resolve();
      });
      socket.addEventListener("error", () => {
        clearTimeout(timer);
        reject(new Error(`CDP WebSocket failed: ${url}`));
      });
    });
    const cdp = new Cdp(socket, trafficPath);
    await cdp.send("Runtime.enable");
    await cdp.send("Page.enable");
    return cdp;
  }

  #record(direction: "send" | "recv", message: CdpMessage): void {
    if (!this.#traffic) return;
    if (message.method === "Page.captureScreenshot" || message.result?.data) {
      this.#traffic.write(
        `${JSON.stringify({ direction, method: message.method ?? "result", screenshot: true })}\n`,
      );
    } else {
      this.#traffic.write(`${JSON.stringify({ direction, message })}\n`);
    }
    void this.#traffic.flush();
  }

  #onMessage(raw: string): void {
    let message: CdpMessage;
    try {
      message = JSON.parse(raw) as CdpMessage;
    } catch {
      return;
    }
    this.#record("recv", message);
    if (typeof message.id === "number") {
      const pending = this.#pending.get(message.id);
      if (!pending) return;
      this.#pending.delete(message.id);
      clearTimeout(pending.timer);
      if (message.error) {
        pending.reject(new Error(`${message.error.message} (${message.error.code})`));
      } else {
        pending.resolve(message.result ?? {});
      }
      return;
    }
    if (message.method === "Runtime.bindingCalled") {
      const params = message.params as
        | { name?: string; payload?: string }
        | undefined;
      if (!params?.name) return;
      const handler = this.#bindings.get(params.name);
      if (!handler) return;
      try {
        handler(JSON.parse(params.payload ?? "null"));
      } catch {
        handler(params.payload);
      }
    }
  }

  #onClose(): void {
    if (this.#closed) return;
    this.#closed = true;
    for (const pending of this.#pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error("CDP connection closed"));
    }
    this.#pending.clear();
  }

  send<T = Record<string, unknown>>(
    method: string,
    params: Record<string, unknown> = {},
    timeoutMs = 30_000,
  ): Promise<T> {
    if (this.#closed) return Promise.reject(new Error("CDP connection closed"));
    const id = this.#nextId++;
    const message = { id, method, params };
    this.#record("send", message);
    return new Promise<T>((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        this.#pending.delete(id);
        rejectPromise(new Error(`CDP timeout: ${method}`));
      }, timeoutMs);
      this.#pending.set(id, {
        resolve: (value) => resolvePromise(value as T),
        reject: rejectPromise,
        timer,
      });
      try {
        this.#ws.send(JSON.stringify(message));
      } catch (error) {
        clearTimeout(timer);
        this.#pending.delete(id);
        rejectPromise(error instanceof Error ? error : new Error(String(error)));
      }
    });
  }

  /** Evaluates an expression in the page and returns its JSON value. */
  async evaluate<T = CdpValue>(
    expression: string,
    options: { timeoutMs?: number; awaitPromise?: boolean } = {},
  ): Promise<T> {
    const response = await this.send<{
      result?: { value?: T; description?: string; type?: string };
      exceptionDetails?: { text?: string; exception?: { description?: string } };
    }>(
      "Runtime.evaluate",
      {
        expression,
        awaitPromise: options.awaitPromise ?? true,
        returnByValue: true,
        userGesture: true,
      },
      options.timeoutMs ?? 30_000,
    );
    if (response.exceptionDetails) {
      const detail =
        response.exceptionDetails.exception?.description ??
        response.exceptionDetails.text ??
        "evaluation failed";
      throw new Error(detail);
    }
    return response.result?.value as T;
  }

  /** Polls a boolean expression until it is true (or times out). */
  async waitForExpression(expression: string, timeoutMs = 15_000, intervalMs = 50): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    let lastError: unknown;
    while (Date.now() < deadline) {
      try {
        if (await this.evaluate<boolean>(`Boolean(${expression})`)) return;
      } catch (error) {
        lastError = error;
      }
      await Bun.sleep(intervalMs);
    }
    const suffix = lastError instanceof Error ? `; last error: ${lastError.message}` : "";
    throw new Error(`timed out waiting for expression: ${expression}${suffix}`);
  }

  waitForSelector(selector: string, timeoutMs = 15_000): Promise<void> {
    return this.waitForExpression(
      `document.querySelector(${JSON.stringify(selector)}) !== null`,
      timeoutMs,
    );
  }

  waitForSelectorGone(selector: string, timeoutMs = 15_000): Promise<void> {
    return this.waitForExpression(
      `document.querySelector(${JSON.stringify(selector)}) === null`,
      timeoutMs,
    );
  }

  /** Clicks the first element matching `selector`; throws when absent. */
  async click(selector: string): Promise<void> {
    const clicked = await this.evaluate<boolean>(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (!(element instanceof HTMLElement)) return false;
      element.click();
      return true;
    })()`);
    if (!clicked) throw new Error(`element not found: ${selector}`);
  }

  async text(selector: string): Promise<string> {
    return this.evaluate<string>(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      return element ? (element.textContent ?? "") : "";
    })()`);
  }

  async exists(selector: string): Promise<boolean> {
    return this.evaluate<boolean>(
      `document.querySelector(${JSON.stringify(selector)}) !== null`,
    );
  }

  /**
   * Sets an input/textarea value through the native setter so React's
   * controlled components see the change, then fires `input`.
   */
  async fill(selector: string, value: string): Promise<void> {
    const applied = await this.evaluate<boolean>(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (!(element instanceof HTMLTextAreaElement || element instanceof HTMLInputElement)) {
        return false;
      }
      const prototype = element instanceof HTMLTextAreaElement
        ? HTMLTextAreaElement.prototype
        : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
      setter?.call(element, ${JSON.stringify(value)});
      element.dispatchEvent(new Event("input", { bubbles: true }));
      return true;
    })()`);
    if (!applied) throw new Error(`input not found: ${selector}`);
  }

  /** Selects an option by value and fires the React `change` event. */
  async select(selector: string, value: string): Promise<void> {
    const applied = await this.evaluate<boolean>(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (!(element instanceof HTMLSelectElement)) return false;
      const setter = Object.getOwnPropertyDescriptor(
        HTMLSelectElement.prototype,
        "value",
      )?.set;
      setter?.call(element, ${JSON.stringify(value)});
      element.dispatchEvent(new Event("change", { bubbles: true }));
      return true;
    })()`);
    if (!applied) throw new Error(`select not found: ${selector}`);
  }

  /** Focuses the element and inserts text through the CDP input domain. */
  async type(selector: string, text: string): Promise<void> {
    const focused = await this.evaluate<boolean>(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (!(element instanceof HTMLElement)) return false;
      element.focus();
      return true;
    })()`);
    if (!focused) throw new Error(`element not found: ${selector}`);
    await this.send("Input.insertText", { text });
  }

  /** Sends a key chord; `modifiers` uses the CDP bitmask (2 = Ctrl). */
  async key(
    key: string,
    options: { code?: string; windowsVirtualKeyCode?: number; modifiers?: number } = {},
  ): Promise<void> {
    const base = {
      key,
      code: options.code ?? key,
      windowsVirtualKeyCode: options.windowsVirtualKeyCode ?? key.toUpperCase().charCodeAt(0),
      modifiers: options.modifiers ?? 0,
    };
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", ...base });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
  }

  pressCtrlS(): Promise<void> {
    return this.key("s", { code: "KeyS", windowsVirtualKeyCode: 83, modifiers: 2 });
  }

  /** Registers a page→script binding. Payloads are parsed as JSON when possible. */
  async addBinding(name: string, handler: (payload: unknown) => void): Promise<void> {
    this.#bindings.set(name, handler);
    await this.send("Runtime.addBinding", { name });
  }

  async screenshot(path: string): Promise<void> {
    mkdirSync(resolve(path, ".."), { recursive: true });
    const result = await this.send<{ data?: string }>("Page.captureScreenshot", {
      format: "png",
      captureBeyondViewport: false,
    });
    if (!result.data) throw new Error("screenshot was empty");
    await Bun.write(path, Buffer.from(result.data, "base64"));
  }

  close(): void {
    try {
      this.#ws.close();
    } catch {
      // already closed
    }
    this.#onClose();
    try {
      void this.#traffic?.flush();
      void this.#traffic?.end();
    } catch {
      // best effort
    }
  }
}

function devExecutable(): string {
  return join(repoRoot, "target", "debug", "windagent-desktop.exe");
}

function releaseExecutable(): string {
  return join(repoRoot, "target", targetTriple, "release", "windagent-desktop.exe");
}

function runtimeHostExecutable(): string {
  return join(repoRoot, "target", "debug", "windagent-runtime-host.exe");
}

let viteChild: Subprocess | null = null;
let devServerProbe: Promise<boolean> | null = null;

async function viteIsReady(): Promise<boolean> {
  try {
    const response = await fetch("http://127.0.0.1:1420/@vite/client", {
      signal: AbortSignal.timeout(500),
    });
    return (
      response.ok &&
      (response.headers.get("content-type") ?? "").includes("javascript")
    );
  } catch {
    return false;
  }
}

/** Starts `bun --bun vite` in apps/desktop when port 1420 is not already up. */
export async function ensureViteServer(): Promise<void> {
  if (devServerProbe === null) {
    devServerProbe = viteIsReady();
  }
  if (await devServerProbe) return;
  if (viteChild === null) {
    viteChild = Bun.spawn([process.execPath, "--bun", "vite"], {
      cwd: desktopDir,
      env: { ...process.env },
      stdout: "ignore",
      stderr: "ignore",
    });
  }
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    if (await viteIsReady()) {
      devServerProbe = Promise.resolve(true);
      return;
    }
    if (viteChild.exitCode !== null) {
      viteChild = null;
      devServerProbe = null;
      throw new Error("Vite exited before it became ready on 127.0.0.1:1420");
    }
    await Bun.sleep(150);
  }
  throw new Error("Vite did not become ready on 127.0.0.1:1420");
}

/** Stops a Vite server started by this module; a reused server is left alone. */
export async function stopViteServer(): Promise<void> {
  if (!viteChild) return;
  const child = viteChild;
  viteChild = null;
  devServerProbe = null;
  Bun.spawnSync(["taskkill", "/PID", String(child.pid), "/T", "/F"], {
    stdout: "ignore",
    stderr: "ignore",
  });
  await Promise.race([child.exited, Bun.sleep(3000)]);
}

/** Builds the debug desktop + runtime host the way `bun run dev` does. */
export async function buildDev(): Promise<void> {
  const config = readFileSync(join(desktopDir, "src-tauri", "tauri.dev.conf.json"), "utf8");
  const child = Bun.spawn(
    [
      "cargo",
      "build",
      "--locked",
      "-p",
      "windagent-desktop",
      "-p",
      "windagent-runtime-host",
    ],
    {
      cwd: repoRoot,
      env: { ...process.env, TAURI_CONFIG: config },
      stdout: "inherit",
      stderr: "inherit",
    },
  );
  if ((await child.exited) !== 0) {
    throw new Error("cargo build for the dev desktop failed");
  }
}

async function freePort(): Promise<number> {
  return new Promise((resolvePort, reject) => {
    const server = createServer();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => resolvePort(port));
    });
  });
}

interface TargetDescription {
  type?: string;
  url?: string;
  webSocketDebuggerUrl?: string;
}

async function findPageTarget(port: number): Promise<TargetDescription | null> {
  try {
    const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
      signal: AbortSignal.timeout(1000),
    });
    if (!response.ok) return null;
    const targets = (await response.json()) as TargetDescription[];
    const pages = targets.filter((target) => target.type === "page");
    return (
      pages.find((target) => target.url?.includes("tauri.localhost")) ??
      pages.find((target) => target.url?.includes("127.0.0.1:1420")) ??
      pages[0] ??
      null
    );
  } catch {
    return null;
  }
}

/** Launches the real desktop app in an isolated profile and connects CDP. */
export async function launch(options: LaunchOptions = {}): Promise<DesktopSession> {
  const mode = options.mode ?? "release";
  if (mode === "dev") {
    // Always run cargo: Tauri's build script tracks TAURI_CONFIG, so this
    // repairs a debug binary last built for the production identifier.
    await buildDev();
    if (!options.skipVite) await ensureViteServer();
    if (!existsSync(runtimeHostExecutable())) {
      throw new Error(
        `Runtime host missing: ${runtimeHostExecutable()}. Run \`bun run dev\` or build the dev workspace.`,
      );
    }
  }
  const executable = mode === "dev" ? devExecutable() : releaseExecutable();
  if (!existsSync(executable)) {
    if (mode === "dev") {
      throw new Error(`Dev desktop missing after build: ${executable}`);
    }
    throw new Error(
      `Release desktop missing: ${executable}. Run \`bun run build\` from the repository root first.`,
    );
  }
  if (mode === "release") {
    const releaseHost = join(repoRoot, "target", targetTriple, "release", "windagent-runtime-host.exe");
    if (!existsSync(releaseHost)) {
      throw new Error(
        `Release runtime host missing next to the desktop: ${releaseHost}. Re-run \`bun run build\`.`,
      );
    }
  }

  const profileRoot = options.profileRoot ?? mkdtempSync(join(tmpdir(), "windagent-m1-"));
  mkdirSync(join(profileRoot, "config"), { recursive: true });
  mkdirSync(join(profileRoot, "data"), { recursive: true });
  mkdirSync(join(profileRoot, "logs"), { recursive: true });

  const port = await freePort();
  const browserArguments = `--remote-debugging-port=${port} --remote-allow-origins=*`;
  const spawnedAt = Date.now();
  const child = Bun.spawn([executable], {
    cwd: repoRoot,
    env: {
      ...process.env,
      ...options.env,
      WINDAGENT_PROFILE_ROOT: profileRoot,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: browserArguments,
    },
    stdout: "ignore",
    stderr: "ignore",
  });

  const timeoutMs = options.timeoutMs ?? 40_000;
  const deadline = Date.now() + timeoutMs;
  let target: TargetDescription | null = null;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(
        `desktop exited with code ${child.exitCode} before CDP was ready (profile: ${profileRoot})`,
      );
    }
    target = await findPageTarget(port);
    if (target?.webSocketDebuggerUrl) break;
    await Bun.sleep(100);
  }
  if (!target?.webSocketDebuggerUrl) {
    killTree(child.pid);
    throw new Error(
      `WebView2 CDP target did not appear within ${timeoutMs} ms (profile: ${profileRoot})`,
    );
  }
  const targetSeenAt = Date.now();

  const cdp = await Cdp.connect(target.webSocketDebuggerUrl, options.trafficPath);
  const connectedAt = Date.now();
  const pid = child.pid;

  return {
    mode,
    pid,
    profileRoot,
    pageUrl: target.url ?? "",
    cdp,
    spawnedAt,
    targetSeenAt,
    connectedAt,
    async close(): Promise<CloseReport> {
      const report = await closeDesktop(child, cdp);
      cdp.close();
      return report;
    },
  };
}

async function waitForExit(child: Subprocess, timeoutMs: number): Promise<boolean> {
  if (child.exitCode !== null) return true;
  const result = await Promise.race([
    child.exited.then(() => true),
    Bun.sleep(timeoutMs).then(() => false),
  ]);
  return result || child.exitCode !== null;
}

/** Runs a PowerShell expression and returns trimmed stdout. */
export function runPowerShell(script: string, timeoutMs = 30_000): string {
  const result = Bun.spawnSync(
    ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
    { stdout: "pipe", stderr: "pipe", timeout: timeoutMs },
  );
  return result.stdout.toString().trim();
}

export function processAlive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  const output = runPowerShell(
    `$p = Get-Process -Id ${pid} -ErrorAction SilentlyContinue; if ($p) { "1" } else { "0" }`,
  );
  return output === "1";
}

function killTree(pid: number): void {
  Bun.spawnSync(["taskkill", "/PID", String(pid), "/T", "/F"], {
    stdout: "ignore",
    stderr: "ignore",
  });
}

async function closeDesktop(child: Subprocess, cdp: Cdp): Promise<CloseReport> {
  if (child.exitCode !== null) return { graceful: true, method: "window.close" };
  // JS close works for windows the page is allowed to close; Tauri may ignore
  // it, so WM_CLOSE (the same message as the title-bar X) follows.
  await cdp.evaluate("window.close(); true").catch(() => undefined);
  if (await waitForExit(child, 2000)) return { graceful: true, method: "window.close" };

  runPowerShell(`(Get-Process -Id ${child.pid} -ErrorAction SilentlyContinue).CloseMainWindow()`);
  if (await waitForExit(child, 7000)) return { graceful: true, method: "wm_close" };

  killTree(child.pid);
  await waitForExit(child, 5000);
  return { graceful: false, method: "kill" };
}

if (import.meta.main) {
  const argv = Bun.argv.slice(2);
  const modeIndex = argv.indexOf("--mode");
  const mode = (modeIndex >= 0 ? argv[modeIndex + 1] : "release") as LaunchMode;
  const profileIndex = argv.indexOf("--profile-root");
  const profileRoot = profileIndex >= 0 ? argv[profileIndex + 1] : undefined;
  const keep = argv.includes("--keep");
  const app = await launch({ mode, profileRoot });
  try {
    await app.cdp.waitForExpression(
      `document.querySelector('[data-testid="start-screen"]') !== null || document.querySelector('[data-testid="app-shell"]') !== null`,
      60_000,
    );
    console.log(
      JSON.stringify(
        {
          pid: app.pid,
          mode: app.mode,
          profileRoot: app.profileRoot,
          pageUrl: app.pageUrl,
          screen: await app.cdp.evaluate<string>(
            `document.querySelector('[data-testid="app-shell"]') ? "app-shell" : "start-screen"`,
          ),
        },
        null,
        2,
      ),
    );
  } finally {
    if (!keep) {
      const report = await app.close();
      console.log(JSON.stringify({ closed: report }));
    }
    await stopViteServer();
  }
}
