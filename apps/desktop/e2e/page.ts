import { afterAll, beforeAll, setDefaultTimeout } from "bun:test";
import { BrowserHarness, type PageHandle } from "./cdp";

setDefaultTimeout(35_000);

export interface Query {
  role?: string; name?: string; nameContains?: string; namePattern?: string; textContains?: string;
  within?: Query; hasPressed?: boolean; enabled?: boolean; index?: number;
}

export interface ElementInfo {
  width: number; left: number; right: number; name: string; text: string; value: string;
  checked: string | null; pressed: string | null; expanded: string | null;
}

const QUERY_HELPERS = `
const norm = (s) => (s || "").replace(/\\s+/g, " ").trim();
const isVisible = (el) => {
  if (!el || !el.isConnected || el.closest("[hidden]")) return false;
  const st = getComputedStyle(el);
  if (st.display === "none" || st.visibility === "hidden" || st.opacity === "0") return false;
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0;
};
const roleOf = (el) => {
  const explicit = el.getAttribute("role");
  if (explicit) return explicit;
  const tag = el.tagName.toLowerCase();
  if (tag === "button" || tag === "article" || tag === "figure" || tag === "img") return tag;
  if (tag === "nav") return "navigation";
  if (tag === "aside") return "complementary";
  if (tag === "dialog" && el.hasAttribute("open")) return "dialog";
  if (tag === "li") return "listitem";
  if (tag === "tr") return "row";
  if (tag === "select") return "combobox";
  if (tag === "textarea") return "textbox";
  if (/^h[1-6]$/.test(tag)) return "heading";
  if (tag === "section" && (el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby"))) return "region";
  if (tag === "input") {
    const t = (el.getAttribute("type") || "text").toLowerCase();
    if (t === "search") return "searchbox";
    if (t === "range") return "slider";
    if (t === "button" || t === "submit" || t === "reset") return "button";
    return t === "checkbox" || t === "file" ? t : "textbox";
  }
  return "";
};
// What a control holds is its value, not part of its name.
const labelText = (label) => {
  const copy = label.cloneNode(true);
  for (const control of copy.querySelectorAll("input, select, textarea")) control.remove();
  return copy.textContent || "";
};
const nameOf = (el) => {
  const aria = el.getAttribute("aria-label");
  if (aria) return norm(aria);
  const by = el.getAttribute("aria-labelledby");
  if (by) {
    const joined = norm(by.split(/\\s+/).map((id) => document.getElementById(id)?.textContent || "").join(" "));
    if (joined) return joined;
  }
  if ("labels" in el && el.labels && el.labels.length > 0) {
    const joined = norm([...el.labels].map(labelText).join(" "));
    if (joined) return joined;
  }
  if (el.tagName === "IMG" && el.getAttribute("alt")) return norm(el.getAttribute("alt"));
  return norm(el.innerText || el.textContent || "");
};
const findAll = (q) => {
  const roots = q.within ? findAll(q.within) : [document];
  const rx = q.namePattern ? new RegExp(q.namePattern) : null;
  const seen = new Set();
  const out = [];
  for (const root of roots) {
    for (const el of root.querySelectorAll("*")) {
      if (seen.has(el) || !isVisible(el)) continue;
      if (q.role && roleOf(el) !== q.role) continue;
      if (q.hasPressed !== undefined && el.hasAttribute("aria-pressed") !== q.hasPressed) continue;
      if (q.enabled && (el.disabled || el.getAttribute("aria-disabled") === "true")) continue;
      const n = nameOf(el);
      if (q.name !== undefined && n !== norm(q.name)) continue;
      if (q.nameContains !== undefined && !n.includes(q.nameContains)) continue;
      if (rx && !rx.test(n)) continue;
      if (q.textContains !== undefined && !norm(el.innerText || el.textContent || "").includes(q.textContains)) continue;
      seen.add(el);
      out.push(el);
    }
  }
  return out;
};
const findOne = (q) => findAll(q)[q.index ?? 0] ?? null;
const describeEl = (el) => {
  const r = el.getBoundingClientRect();
  return {
    width: r.width, left: r.left, right: r.right,
    name: nameOf(el), text: norm(el.innerText || el.textContent || ""),
    value: "value" in el ? String(el.value ?? "") : "",
    checked: el.getAttribute("aria-checked"), pressed: el.getAttribute("aria-pressed"),
    expanded: el.getAttribute("aria-expanded"),
  };
};
`;

const KEY_CODES: Record<string, { code: string; vk: number }> = {
  Enter: { code: "Enter", vk: 13 },
  Escape: { code: "Escape", vk: 27 },
  Backspace: { code: "Backspace", vk: 8 },
};

export class Page {
  currentStep = "Khởi tạo";
  constructor(private readonly handle: PageHandle) {}
  get session() { return this.handle.session; }

  async step<T>(name: string, body: () => Promise<T>): Promise<T> {
    this.currentStep = name;
    const result = await body();
    this.assertNoErrors();
    return result;
  }

  assertNoErrors(): void {
    if (this.handle.errors.length === 0) return;
    throw new Error(`Trang có lỗi JavaScript chưa bắt:\n- ${this.handle.errors.join("\n- ")}`);
  }

  async eval<T>(expression: string): Promise<T> {
    const reply = await this.session.send<{
      result?: { value?: T };
      exceptionDetails?: { text?: string; exception?: { description?: string } };
    }>("Runtime.evaluate", {
      expression: `(() => { ${QUERY_HELPERS}\nreturn (${expression}); })()`,
      returnByValue: true,
      awaitPromise: true,
    });
    if (reply.exceptionDetails) {
      throw new Error(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text ?? "Lỗi evaluate");
    }
    return reply.result?.value as T;
  }

  async waitFor<T>(
    check: () => Promise<T | null | undefined | false>,
    label: string,
    timeoutMs = 10_000,
    intervalMs = 40,
  ): Promise<T> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      this.assertNoErrors();
      const value = await check();
      if (value !== null && value !== undefined && value !== false) return value as T;
      await Bun.sleep(intervalMs);
    }
    this.assertNoErrors();
    throw new Error(`Hết thời gian chờ (${timeoutMs} ms): ${label}`);
  }

  queryAll(query: Query): Promise<ElementInfo[]> {
    return this.eval<ElementInfo[]>(`findAll(${JSON.stringify(query)}).map(describeEl)`);
  }

  queryOne(query: Query): Promise<ElementInfo | null> {
    return this.eval<ElementInfo | null>(`(() => { const el = findOne(${JSON.stringify(query)}); return el ? describeEl(el) : null; })()`);
  }

  waitElement(query: Query, timeoutMs = 10_000): Promise<ElementInfo> {
    return this.waitFor(() => this.queryOne(query), `phần tử ${JSON.stringify(query)}`, timeoutMs);
  }

  async waitGone(query: Query, timeoutMs = 10_000): Promise<void> {
    await this.waitFor(async () => ((await this.queryOne(query)) === null ? true : false), `ẩn ${JSON.stringify(query)}`, timeoutMs);
  }

  waitText(text: string, within?: Query, timeoutMs = 10_000): Promise<boolean> {
    const scope = within ? `findOne(${JSON.stringify(within)})` : "document.body";
    return this.waitFor(
      () => this.eval<boolean>(`(() => { const r = ${scope}; return Boolean(r && norm(r.innerText).includes(${JSON.stringify(text)})); })()`),
      `chữ "${text}"`,
      timeoutMs,
    );
  }

  async click(query: Query, timeoutMs = 10_000): Promise<void> {
    const ready = { ...query, enabled: true };
    await this.waitElement(ready, timeoutMs);
    const point = await this.eval<{ x: number; y: number } | null>(
      `(() => {
        const el = findOne(${JSON.stringify(ready)});
        if (!el) return null;
        const middle = () => {
          const r = el.getBoundingClientRect();
          return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
        };
        // Outside the window, or scrolled out of sight in a list or dialog.
        const { x, y } = middle();
        if (!el.contains(document.elementFromPoint(x, y))) el.scrollIntoView({ block: "center", inline: "center" });
        return middle();
      })()`,
    );
    if (!point) throw new Error(`Không thấy phần tử để bấm: ${JSON.stringify(query)}`);
    await this.session.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y });
    await this.session.send("Input.dispatchMouseEvent", { type: "mousePressed", x: point.x, y: point.y, button: "left", clickCount: 1 });
    await this.session.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: point.x, y: point.y, button: "left", clickCount: 1 });
  }

  async focus(query: Query): Promise<void> {
    await this.click(query);
    await this.eval<boolean>(`(() => { const el = findOne(${JSON.stringify(query)}); if (!el) return false; el.focus(); return true; })()`);
  }

  async fill(query: Query, text: string): Promise<void> {
    await this.focus(query);
    const hadText = await this.eval<boolean>(
      `(() => { const el = findOne(${JSON.stringify(query)}); if (!el) return false; el.focus(); if ("select" in el) el.select(); return Boolean(el.value); })()`,
    );
    if (text.length > 0) await this.session.send("Input.insertText", { text });
    else if (hadText) await this.pressKey("Backspace");
    await this.waitFor(async () => ((await this.queryOne(query))?.value === text ? true : false), `giá trị ô nhập`, 3000);
  }

  async appendText(query: Query, text: string): Promise<void> {
    await this.focus(query);
    await this.eval<boolean>(
      `(() => { const el = findOne(${JSON.stringify(query)}); if (!el) return false; el.focus(); if ("setSelectionRange" in el) el.setSelectionRange(el.value.length, el.value.length); return true; })()`,
    );
    await this.session.send("Input.insertText", { text });
  }

  async pressKey(key: keyof typeof KEY_CODES): Promise<void> {
    const info = KEY_CODES[key];
    if (!info) throw new Error(`Chưa khai báo phím ${key}`);
    await this.session.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key, code: info.code, windowsVirtualKeyCode: info.vk, nativeVirtualKeyCode: info.vk });
    await this.session.send("Input.dispatchKeyEvent", { type: "keyUp", key, code: info.code, windowsVirtualKeyCode: info.vk, nativeVirtualKeyCode: info.vk });
  }

  async setFileInput(within: Query, files: string[]): Promise<void> {
    await this.session.send("DOM.getDocument", { depth: 0 });
    const evalRes = await this.session.send<{ result?: { objectId?: string } }>("Runtime.evaluate", {
      expression: `(() => { ${QUERY_HELPERS}\nconst root = findOne(${JSON.stringify(within)}); return root ? root.querySelector('input[type="file"]') : null; })()`,
      returnByValue: false,
    });
    const objectId = evalRes.result?.objectId;
    if (!objectId) throw new Error("Không tìm thấy ô chọn tệp (input[type=file]).");
    try {
      const { nodeId } = await this.session.send<{ nodeId: number }>("DOM.requestNode", { objectId });
      await this.session.send("DOM.setFileInputFiles", { nodeId, files });
    } finally {
      try { await this.session.send("Runtime.releaseObject", { objectId }); } catch { /* Ignore release error. */ }
    }
  }

  async reload(): Promise<void> { await this.handle.reload(); await this.waitReady(); }

  async waitReady(): Promise<void> {
    await this.waitElement({ role: "navigation", name: "Trang" }, 15_000);
    await this.waitFor(
      () => this.eval<boolean>(`(() => { const m = document.querySelector("main"); return Boolean(m && !norm(m.innerText).includes("Đang mở dự án.")); })()`),
      "dự án mở xong",
      15_000,
    );
  }

  goPage(name: "Thư mục" | "Agent" | "Quản lý" | "Máy ảo" | "Gateway"): Promise<void> {
    const rail: Query = { role: "navigation", name: "Trang" };
    if (name === "Agent") return this.click({ role: "button", namePattern: "^Agent(?:\\s*\\d+\\+?)?$", within: rail });
    return this.click({ role: "button", name, within: rail });
  }
}

export function createSuite() {
  let harness: BrowserHarness | undefined;
  beforeAll(async () => { harness = await BrowserHarness.start(); });
  afterAll(async () => { await harness?.close(); harness = undefined; });

  return async function runCase(caseName: string, body: (page: Page) => Promise<void>, path = "/"): Promise<void> {
    if (!harness) throw new Error("Chưa khởi động trình duyệt cho bộ kiểm thử.");
    const handle = await harness.openPage(path);
    const page = new Page(handle);
    try {
      await page.step("Mở ứng dụng", () => page.waitReady());
      await body(page);
      page.currentStep = "Kiểm tra lỗi JavaScript cuối ca";
      page.assertNoErrors();
    } catch (error) {
      let shot = "(không chụp được ảnh)";
      try { shot = await handle.screenshot(caseName); } catch { /* Browser may already be closed. */ }
      const detail = error instanceof Error ? error.message : String(error);
      const message = `[E2E trượt] Ca: ${caseName} | Bước: ${page.currentStep}\nẢnh chụp: ${shot}\nChi tiết: ${detail}`;
      console.error(message);
      throw new Error(message, { cause: error });
    } finally {
      await handle.close();
    }
  };
}
