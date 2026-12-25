import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const APP_DIR = join(import.meta.dir, "..");
const STARTUP_TIMEOUT_MS = 20_000;

type PipedProc = Bun.Subprocess<"ignore", "pipe", "pipe">;
type Dict = Record<string, unknown>;
type Listener = (params: Dict) => void;

interface CdpMessage {
  id?: number; result?: Dict; error?: { code: number; message: string };
  method?: string; params?: Dict; sessionId?: string;
}

const cleanups = new Set<() => void>();
let signalsBound = false;

function bindCleanupSignals(): void {
  if (signalsBound) return;
  signalsBound = true;
  const runAll = () => { for (const fn of cleanups) { try { fn(); } catch { /* Ignore teardown error. */ } } };
  process.once("exit", runAll);
  process.once("SIGINT", () => { runAll(); process.exit(130); });
  process.once("SIGTERM", () => { runAll(); process.exit(143); });
}

export function findBrowser(): string {
  const env = [process.env["CHROME_PATH"], process.env["EDGE_PATH"]].filter((v): v is string => Boolean(v));
  const paths: string[] = [...env];
  if (process.platform === "win32") {
    const roots = [
      process.env["PROGRAMFILES"], process.env["PROGRAMFILES(X86)"], process.env["LOCALAPPDATA"],
      "C:\\Program Files", "C:\\Program Files (x86)",
    ].filter((r): r is string => Boolean(r));
    for (const r of roots) {
      paths.push(join(r, "Google\\Chrome\\Application\\chrome.exe"), join(r, "Microsoft\\Edge\\Application\\msedge.exe"), join(r, "Chromium\\Application\\chrome.exe"));
    }
  } else if (process.platform === "darwin") {
    paths.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge");
  } else {
    paths.push("/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/microsoft-edge");
  }
  for (const bin of ["chrome", "msedge", "google-chrome", "chromium", "microsoft-edge"]) {
    const found = Bun.which(bin);
    if (found) paths.push(found);
  }
  for (const candidate of paths) if (existsSync(candidate)) return candidate;
  throw new Error("Không tìm thấy trình duyệt Chrome hoặc Edge đã cài trên máy. Cần cài Chrome hoặc Edge để chạy kiểm thử E2E.");
}

const shared = globalThis as { e2eBuild?: Promise<string> };

/**
 * The app as shipped, built once per run and shared by the test files. A dev
 * server would allow one run per project and reload the page while it warms up.
 */
function buildApp(): Promise<string> {
  shared.e2eBuild ??= (async () => {
    // One fixed, ignored place: `bun test` gives no reliable moment to remove a temporary one.
    const dir = join(APP_DIR, "node_modules", ".e2e-dist");
    const proc = Bun.spawn([process.execPath, "--bun", "vite", "build", "--outDir", dir, "--emptyOutDir", "--logLevel", "error"], {
      cwd: APP_DIR,
      stdout: "pipe",
      stderr: "pipe",
    });
    const [out, err, code] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text(), proc.exited]);
    if (code !== 0) throw new Error(`Không build được app (mã ${code}):\n${out}${err}`);
    return dir;
  })();
  return shared.e2eBuild;
}

function serve(dir: string): Bun.Server<undefined> {
  return Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = decodeURIComponent(new URL(request.url).pathname);
      const file = Bun.file(join(dir, path === "/" ? "index.html" : path));
      return (await file.exists()) ? new Response(file) : new Response(null, { status: 404 });
    },
  });
}

async function drain(stream: ReadableStream<Uint8Array>, sink: string[]): Promise<void> {
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  try {
    for (let chunk = await reader.read(); !chunk.done; chunk = await reader.read()) {
      if (chunk.value) {
        sink.push(decoder.decode(chunk.value, { stream: true }));
        if (sink.length > 40) sink.shift();
      }
    }
  } catch { /* Pipe closed on process exit. */ }
}

function removeDirSoon(dir: string): void {
  for (let attempt = 0; attempt < 5; attempt++) {
    try { rmSync(dir, { recursive: true, force: true }); return; } catch { Bun.sleepSync(80); }
  }
}

class CdpConnection {
  private nextId = 0;
  private readonly pending = new Map<number, { resolve(v: Dict): void; reject(e: Error): void }>();
  private readonly listeners = new Map<string, Set<Listener>>();

  private constructor(private readonly ws: WebSocket) {
    ws.addEventListener("message", (event) => {
      const msg = JSON.parse(String(event.data)) as CdpMessage;
      if (msg.id !== undefined) {
        const entry = this.pending.get(msg.id);
        if (!entry) return;
        this.pending.delete(msg.id);
        if (msg.error) entry.reject(new Error(`CDP lỗi (${msg.error.code}): ${msg.error.message}`));
        else entry.resolve(msg.result ?? {});
        return;
      }
      if (!msg.method) return;
      const set = this.listeners.get(`${msg.sessionId ?? ""}\u0000${msg.method}`);
      for (const listener of set ?? []) listener(msg.params ?? {});
    });
    ws.addEventListener("close", () => this.failAll("Kết nối CDP tới trình duyệt đã đóng."));
    ws.addEventListener("error", () => this.failAll("Lỗi WebSocket khi kết nối CDP."));
  }

  static connect(url: string): Promise<CdpConnection> {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(url);
      ws.addEventListener("open", () => resolve(new CdpConnection(ws)), { once: true });
      ws.addEventListener("error", () => reject(new Error(`Không kết nối được CDP tại ${url}`)), { once: true });
    });
  }

  send<T = Dict>(method: string, params?: Dict, sessionId?: string): Promise<T> {
    const id = ++this.nextId;
    const payload: Dict = { id, method };
    if (params !== undefined) payload["params"] = params;
    if (sessionId !== undefined) payload["sessionId"] = sessionId;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: (value) => resolve(value as T), reject });
      this.ws.send(JSON.stringify(payload));
    });
  }

  on(sessionId: string, method: string, listener: Listener): () => void {
    const key = `${sessionId}\u0000${method}`;
    let set = this.listeners.get(key);
    if (!set) this.listeners.set(key, (set = new Set()));
    set.add(listener);
    return () => set.delete(listener);
  }

  close(): void { this.ws.close(); }

  private failAll(message: string): void {
    for (const entry of this.pending.values()) entry.reject(new Error(message));
    this.pending.clear();
  }
}

export class CdpSession {
  constructor(private readonly conn: CdpConnection, readonly id: string) {}
  send<T = Dict>(method: string, params?: Dict): Promise<T> { return this.conn.send<T>(method, params, this.id); }
  on(method: string, listener: Listener): () => void { return this.conn.on(this.id, method, listener); }

  waitEvent(method: string, timeoutMs = 15_000): Promise<Dict> {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { off(); reject(new Error(`Quá thời gian chờ sự kiện CDP ${method}.`)); }, timeoutMs);
      const off = this.on(method, (params) => { clearTimeout(timer); off(); resolve(params); });
    });
  }
}

export interface PageHandle {
  readonly session: CdpSession; readonly errors: string[];
  reload(): Promise<void>; screenshot(label: string): Promise<string>; close(): Promise<void>;
}

function formatException(params: Dict): string {
  const d = params["exceptionDetails"] as
    | { text?: string; url?: string; lineNumber?: number; exception?: { description?: string; value?: unknown } }
    | undefined;
  if (!d) return "Lỗi JavaScript chưa bắt trong trang.";
  const body = d.exception?.description ?? (d.exception?.value !== undefined ? String(d.exception.value) : d.text);
  return `${body ?? "Lỗi JavaScript chưa bắt"}${d.url ? ` (${d.url}:${(d.lineNumber ?? 0) + 1})` : ""}`;
}

export class BrowserHarness {
  private closed = false;

  private constructor(
    readonly baseUrl: string, private readonly server: Bun.Server<undefined>, private readonly browser: PipedProc,
    private readonly conn: CdpConnection, private readonly profileDir: string, private readonly unregister: () => void,
  ) {}

  static async start(): Promise<BrowserHarness> {
    bindCleanupSignals();
    const browserBin = findBrowser();
    const server = serve(await buildApp());
    const baseUrl = server.url.origin;

    const profileDir = mkdtempSync(join(tmpdir(), "windagent-e2e-profile-"));
    let browser: PipedProc | undefined;
    const forceKill = () => {
      try { browser?.kill(); } catch { /* Already exited. */ }
      void server.stop(true);
      removeDirSoon(profileDir);
    };
    cleanups.add(forceKill);

    try {
      const browserLogs: string[] = [];
      browser = Bun.spawn(
        [
          browserBin, "--headless=new", `--user-data-dir=${profileDir}`, "--remote-debugging-port=0",
          "--window-size=1440,900", "--no-first-run", "--no-default-browser-check", "--disable-background-networking",
          "--disable-default-apps", "--disable-extensions", "--disable-sync", "--metrics-recording-only", "--mute-audio", "about:blank",
        ],
        { stdout: "pipe", stderr: "pipe" },
      );
      void drain(browser.stdout, browserLogs);
      void drain(browser.stderr, browserLogs);
      const portFile = join(profileDir, "DevToolsActivePort");
      const wsUrl = await waitProcess(browser, browserLogs, "Trình duyệt", () => {
        if (!existsSync(portFile)) return undefined;
        const [p, wsPath] = readFileSync(portFile, "utf8").split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
        return p && wsPath ? `ws://127.0.0.1:${p}${wsPath}` : undefined;
      });
      return new BrowserHarness(baseUrl, server, browser, await CdpConnection.connect(wsUrl), profileDir, () => cleanups.delete(forceKill));
    } catch (error) {
      cleanups.delete(forceKill);
      forceKill();
      throw error;
    }
  }

  async openPage(path = "/"): Promise<PageHandle> {
    const { browserContextId } = await this.conn.send<{ browserContextId: string }>("Target.createBrowserContext", { disposeOnDetach: true });
    const { targetId } = await this.conn.send<{ targetId: string }>("Target.createTarget", { url: "about:blank", browserContextId, width: 1440, height: 900 });
    const { sessionId } = await this.conn.send<{ sessionId: string }>("Target.attachToTarget", { targetId, flatten: true });
    const session = new CdpSession(this.conn, sessionId);
    const errors: string[] = [];
    const offError = session.on("Runtime.exceptionThrown", (params) => errors.push(formatException(params)));
    await Promise.all([
      session.send("Page.enable"), session.send("Runtime.enable"), session.send("DOM.enable"),
      session.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false }),
    ]);
    const loaded = session.waitEvent("Page.loadEventFired", 15_000);
    await session.send("Page.navigate", { url: `${this.baseUrl}${path}` });
    await loaded;
    await session.send("DOM.getDocument", { depth: 0 });
    return {
      session, errors,
      reload: async () => {
        const done = session.waitEvent("Page.loadEventFired", 15_000);
        await session.send("Page.reload");
        await done;
        await session.send("DOM.getDocument", { depth: 0 });
      },
      screenshot: async (label: string) => {
        const { data } = await session.send<{ data: string }>("Page.captureScreenshot", { format: "png" });
        const file = join(tmpdir(), `windagent-e2e-${label.replace(/[^a-zA-Z0-9_-]+/g, "-").slice(0, 60) || "e2e"}-${Date.now()}.png`);
        writeFileSync(file, Buffer.from(data, "base64"));
        return file;
      },
      close: async () => {
        offError();
        try { await this.conn.send("Target.closeTarget", { targetId }); } catch { /* Already closed. */ }
        try { await this.conn.send("Target.disposeBrowserContext", { browserContextId }); } catch { /* Disposed. */ }
      },
    };
  }

  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.unregister();
    try { await Promise.race([this.conn.send("Browser.close"), Bun.sleep(1500)]); } catch { /* Already closed. */ }
    this.conn.close();
    if (this.browser.exitCode === null) this.browser.kill();
    await Promise.all([Promise.race([this.browser.exited, Bun.sleep(2000)]), this.server.stop(true)]);
    removeDirSoon(this.profileDir);
  }
}

async function waitProcess<T>(proc: PipedProc, logs: string[], label: string, probe: () => T | false | undefined | Promise<T | false | undefined>): Promise<T> {
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (proc.exitCode !== null) throw new Error(`${label} thoát sớm với mã ${proc.exitCode}:\n${logs.join("")}`);
    const value = await probe();
    if (value !== false && value !== undefined) return value as T;
    await Bun.sleep(60);
  }
  throw new Error(`${label} không sẵn sàng sau ${STARTUP_TIMEOUT_MS} ms:\n${logs.join("")}`);
}
