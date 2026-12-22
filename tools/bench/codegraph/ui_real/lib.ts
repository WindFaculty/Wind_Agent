/** Small CDP / system helpers for the CG9b real-host UI harness (Bun, no deps). */

import { existsSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

interface CdpResponse {
  id?: number;
  result?: Record<string, unknown>;
  error?: { message?: string };
  method?: string;
  params?: Record<string, unknown>;
}

export interface ConsoleEntry {
  type: string;
  text: string;
}

export class Cdp {
  #ws: WebSocket;
  #id = 1;
  #pending = new Map<number, { resolve: (v: Record<string, unknown>) => void; reject: (e: Error) => void }>();
  consoleErrors: ConsoleEntry[] = [];
  exceptions: string[] = [];
  /** Every console message (for debugging harness noise). */
  consoleAll: ConsoleEntry[] = [];

  constructor(ws: WebSocket) {
    this.#ws = ws;
    ws.addEventListener("message", (event) => {
      const msg = JSON.parse(String(event.data)) as CdpResponse;
      if (typeof msg.id === "number") {
        const pending = this.#pending.get(msg.id);
        if (!pending) return;
        this.#pending.delete(msg.id);
        if (msg.error) pending.reject(new Error(msg.error.message ?? "CDP error"));
        else pending.resolve(msg.result ?? {});
        return;
      }
      if (msg.method === "Runtime.consoleAPICalled") {
        const p = msg.params as { type?: string; args?: { value?: unknown; description?: string }[] };
        const text = (p?.args ?? [])
          .map((a) => (typeof a.value === "string" ? a.value : a.description ?? JSON.stringify(a.value)))
          .join(" ");
        const entry = { type: p?.type ?? "log", text };
        this.consoleAll.push(entry);
        if (entry.type === "error") this.consoleErrors.push(entry);
      }
      if (msg.method === "Runtime.exceptionThrown") {
        const p = msg.params as { exceptionDetails?: { text?: string; exception?: { description?: string } } };
        this.exceptions.push(p?.exceptionDetails?.exception?.description ?? p?.exceptionDetails?.text ?? "exception");
      }
    });
  }

  send(method: string, params: Record<string, unknown> = {}, timeoutMs = 30_000): Promise<Record<string, unknown>> {
    const id = this.#id++;
    return new Promise((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        this.#pending.delete(id);
        rejectPromise(new Error(`CDP timeout: ${method}`));
      }, timeoutMs);
      this.#pending.set(id, {
        resolve: (value) => {
          clearTimeout(timer);
          resolvePromise(value);
        },
        reject: (error) => {
          clearTimeout(timer);
          rejectPromise(error);
        },
      });
      this.#ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate<T = unknown>(expression: string, awaitPromise = true): Promise<T> {
    const res = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise,
      returnByValue: true,
      userGesture: true,
    });
    const details = res.exceptionDetails as { text?: string; exception?: { description?: string } } | undefined;
    if (details) throw new Error(details.exception?.description ?? details.text ?? "evaluation failed");
    return (res.result as { value?: T } | undefined)?.value as T;
  }

  async waitFor<T = unknown>(expression: string, timeoutMs = 20_000, intervalMs = 50, label = expression): Promise<T> {
    const deadline = Date.now() + timeoutMs;
    let last: unknown;
    while (Date.now() < deadline) {
      try {
        const value = await this.evaluate<T>(expression);
        if (value) return value;
      } catch (error) {
        last = error;
      }
      await Bun.sleep(intervalMs);
    }
    throw new Error(`timeout waiting for ${label}; last=${String(last)}`);
  }

  async click(selector: string): Promise<void> {
    const ok = await this.evaluate<boolean>(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      el.scrollIntoView({ block: "nearest" });
      el.click();
      return true;
    })()`);
    if (!ok) throw new Error(`selector not found: ${selector}`);
  }

  async clickByText(selector: string, text: string): Promise<void> {
    const ok = await this.evaluate<boolean>(`(() => {
      const els = [...document.querySelectorAll(${JSON.stringify(selector)})];
      const el = els.find((e) => (e.textContent || "").includes(${JSON.stringify(text)}));
      if (!el) return false;
      el.scrollIntoView({ block: "nearest" });
      el.click();
      return true;
    })()`);
    if (!ok) throw new Error(`no ${selector} with text ${text}`);
  }

  async setInput(selector: string, value: string): Promise<void> {
    const ok = await this.evaluate<boolean>(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, "value").set;
      setter.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event("input", { bubbles: true }));
      return true;
    })()`);
    if (!ok) throw new Error(`input not found: ${selector}`);
  }

  async text(selector: string): Promise<string> {
    return this.evaluate<string>(`(document.querySelector(${JSON.stringify(selector)})?.innerText ?? "")`);
  }

  async exists(selector: string): Promise<boolean> {
    return this.evaluate<boolean>(`Boolean(document.querySelector(${JSON.stringify(selector)}))`);
  }

  /** Real key press through CDP (React keydown handlers see it). */
  async key(key: string, code: string, vk: number): Promise<void> {
    await this.send("Input.dispatchKeyEvent", {
      type: "keyDown",
      key,
      code,
      windowsVirtualKeyCode: vk,
      nativeVirtualKeyCode: vk,
    });
    await this.send("Input.dispatchKeyEvent", {
      type: "keyUp",
      key,
      code,
      windowsVirtualKeyCode: vk,
      nativeVirtualKeyCode: vk,
    });
  }

  async screenshot(path: string): Promise<number> {
    const shot = await this.send("Page.captureScreenshot", { format: "png" });
    const data = Buffer.from(String(shot.data), "base64");
    await Bun.write(path, data);
    return data.length;
  }
}

export function findChrome(): string {
  const candidates = [
    process.env.CHROME_PATH,
    "C:/Program Files/Google/Chrome/Application/chrome.exe",
    "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
    "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
  ].filter(Boolean) as string[];
  for (const candidate of candidates) if (existsSync(candidate)) return candidate;
  throw new Error("no Chrome/Edge found; set CHROME_PATH");
}

export interface ChromeSession {
  child: ReturnType<typeof Bun.spawn>;
  cdp: Cdp;
  port: number;
}

export async function launchChrome(chrome: string, profileDir: string, extraArgs: string[] = []): Promise<ChromeSession> {
  mkdirSync(profileDir, { recursive: true });
  const child = Bun.spawn(
    [
      chrome,
      "--headless=new",
      "--remote-debugging-port=0",
      `--user-data-dir=${profileDir}`,
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-extensions",
      "--disable-background-networking",
      "--disable-component-update",
      "--disable-sync",
      "--metrics-recording-only",
      "--window-size=1440,900",
      ...extraArgs,
      "about:blank",
    ],
    { stdout: "ignore", stderr: "ignore" },
  );
  const portFile = join(profileDir, "DevToolsActivePort");
  const deadline = Date.now() + 20_000;
  while (!existsSync(portFile) && Date.now() < deadline) await Bun.sleep(100);
  if (!existsSync(portFile)) throw new Error("Chrome did not write DevToolsActivePort");
  await Bun.sleep(200);
  const port = Number(readFileSync(portFile, "utf8").split(/\r?\n/)[0]);
  if (!port) throw new Error("Chrome DevToolsActivePort invalid");
  let wsUrl: string | undefined;
  for (let i = 0; i < 100 && !wsUrl; i += 1) {
    try {
      const list = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()) as { type: string; webSocketDebuggerUrl?: string }[];
      wsUrl = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl)?.webSocketDebuggerUrl;
    } catch {
      // Wait for endpoint.
    }
    if (!wsUrl) await Bun.sleep(100);
  }
  if (!wsUrl) throw new Error("no CDP page target");
  const ws = new WebSocket(wsUrl);
  await new Promise<void>((resolveOpen, reject) => {
    ws.addEventListener("open", () => resolveOpen());
    ws.addEventListener("error", () => reject(new Error("CDP websocket failed")));
  });
  const cdp = new Cdp(ws);
  await cdp.send("Runtime.enable");
  await cdp.send("Page.enable");
  return { child, cdp, port };
}

export interface CpuSample {
  at: string;
  loadPercent: number | null;
  cargoOrRustc: number;
}

export function cpuSample(): CpuSample {
  const at = new Date().toISOString();
  if (process.platform !== "win32") return { at, loadPercent: null, cargoOrRustc: 0 };
  const script =
    "$l=(Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average; " +
    "$p=(Get-Process cargo,rustc -ErrorAction SilentlyContinue | Measure-Object).Count; " +
    "Write-Output (\"{0}|{1}\" -f $l, $p)";
  try {
    const proc = Bun.spawnSync(["powershell", "-NoProfile", "-Command", script], { stdout: "pipe", stderr: "ignore" });
    const line = new TextDecoder().decode(proc.stdout).trim();
    const [load, procs] = line.split("|");
    return {
      at,
      loadPercent: load ? Number(load) : null,
      cargoOrRustc: procs ? Number(procs) : 0,
    };
  } catch {
    return { at, loadPercent: null, cargoOrRustc: 0 };
  }
}

export function parseArgs(argv: string[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]!;
    if (!arg.startsWith("--")) continue;
    out[arg.slice(2)] = argv[i + 1] && !argv[i + 1]!.startsWith("--") ? argv[++i]! : "true";
  }
  return out;
}

export function percentile(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.round((sorted.length - 1) * p)));
  return sorted[idx]!;
}

export function summarizeDeltas(deltas: number[]): Record<string, number> {
  const sorted = deltas.filter((d) => Number.isFinite(d) && d > 0).sort((a, b) => a - b);
  return {
    n: sorted.length,
    p50: +percentile(sorted, 0.5).toFixed(2),
    p95: +percentile(sorted, 0.95).toFixed(2),
    max: +(sorted[sorted.length - 1] ?? 0).toFixed(2),
    mean: +(sorted.reduce((a, b) => a + b, 0) / Math.max(1, sorted.length)).toFixed(2),
  };
}
