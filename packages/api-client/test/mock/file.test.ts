import { describe, expect, test } from "bun:test";

import type { WorkspaceFilesChanged } from "../../src/generated/types";
import { START_MS } from "../../src/mock/clock";
import { RpcFailure, connect } from "./harness";

const WS = "ws_mock";

async function subscribed() {
  const host = await connect();
  const tree = host.send("file.list", { workspace_id: WS, path: "", depth: 3 });
  host.send("event.subscribe", {
    topics: [{ topic: `workspace:${WS}`, since: tree.watermark }],
  });
  const changed = () =>
    host.events
      .filter((event) => event.topic === `workspace:${WS}` && event.type === "files.changed")
      .map((event) => event.data as WorkspaceFilesChanged);
  return { host, tree, changed };
}

describe("files", () => {
  test("the tree lists folders and files by depth and flags secrets", async () => {
    const { host, tree } = await subscribed();
    expect(tree.items.map((entry) => entry.path)).toContain("docs/khao-sat.md");
    const top = host.send("file.list", { workspace_id: WS, path: "", depth: 1 }).items;
    expect(top.map((entry) => entry.path)).toContain("README.md");
    expect(top.map((entry) => entry.path)).toContain("docs");
    expect(top.find((entry) => entry.path === "docs")?.kind).toBe("directory");
    expect(top.some((entry) => entry.path === "docs/khao-sat.md")).toBe(false);
    expect(top.find((entry) => entry.path === ".env")).toMatchObject({
      kind: "file",
      is_secret: true,
    });
    expect(tree.items.find((entry) => entry.path === "dist/bundle.js")).toMatchObject({
      is_ignored: true,
    });
    const docs = host.send("file.list", { workspace_id: WS, path: "docs", depth: 1 });
    expect(docs.items.map((entry) => entry.path)).toEqual(["docs/ke-hoach.html", "docs/khao-sat.md"]);
    const paged = host.send("file.list", { workspace_id: WS, path: "", depth: 3, limit: 3 });
    expect(paged.items).toHaveLength(3);
    expect(paged.next_cursor).toBeDefined();
    const rest = host.send("file.list", {
      workspace_id: WS,
      path: "",
      depth: 3,
      limit: 3,
      cursor: paged.next_cursor ?? "",
    });
    expect(rest.items.some((entry) => entry.path === paged.items[0]?.path)).toBe(false);
  });

  test("reading a file returns lines, version and refuses secrets", async () => {
    const { host } = await subscribed();
    const read = host.send("file.read", { workspace_id: WS, path: "docs/khao-sat.md" });
    expect(read.content).toContain("# Khảo sát giao diện cũ");
    expect(read.encoding).toBe("utf8");
    expect(read.eol).toBe("lf");
    expect(read.version.sha256).toHaveLength(64);
    expect(read.version.size).toBe(new TextEncoder().encode(read.content).length);
    const lines = read.content.match(/[^\r\n]*(?:\r\n|\r|\n)|[^\r\n]+$/g) ?? [];
    expect(read.total_lines).toBe(lines.length);
    expect(read.truncated).toBe(false);
    expect(read.watermark.seq).toBe(0);

    const first = host.send("file.read", {
      workspace_id: WS,
      path: "docs/khao-sat.md",
      range: { start_line: 1, end_line: 2 },
    });
    expect(first.content).toBe(`${lines[0] ?? ""}${lines[1] ?? ""}`);
    expect(first.truncated).toBe(true);

    try {
      host.send("file.read", { workspace_id: WS, path: ".env" });
      throw new Error("expected secret_file");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("secret_file");
    }
  });

  test("saving changes the file, sends files.changed and catches stale versions", async () => {
    const { host, changed } = await subscribed();
    const read = host.send("file.read", { workspace_id: WS, path: "src/auth/session.ts" });
    const next = `${read.content}export const stale = false;\n`;
    const saved = host.send("file.write", {
      workspace_id: WS,
      path: "src/auth/session.ts",
      expected_version: read.version,
      content: next,
    });
    expect(saved.change_id).toMatch(/^chg_/);
    expect(saved.version.sha256).not.toBe(read.version.sha256);
    expect(changed()).toEqual([
      { paths: ["src/auth/session.ts"], source: "user", external: false },
    ]);
    const reread = host.send("file.read", { workspace_id: WS, path: "src/auth/session.ts" });
    expect(reread.content).toBe(next);
    expect(reread.version).toEqual(saved.version);

    try {
      host.send("file.write", {
        workspace_id: WS,
        path: "src/auth/session.ts",
        expected_version: read.version,
        content: "old",
      });
      throw new Error("expected conflict");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("conflict");
      expect((error as RpcFailure).data.details?.current_version).toEqual(saved.version);
    }
    expect(host.send("file.read", { workspace_id: WS, path: "src/auth/session.ts" }).content).toBe(next);
  });

  test("saving fails while a turn holds the workspace and creates new files", async () => {
    const host = await connect();
    const session = host.newSession("Giữ khóa");
    host.startTurn(session);
    try {
      host.send("file.write", {
        workspace_id: WS,
        path: "README.md",
        expected_version: { sha256: "x", size: 1, mtime_ms: 0 },
        content: "x",
      });
      throw new Error("expected workspace_busy");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("workspace_busy");
    }
    host.advance(30_000);

    const made = host.send("file.write", {
      workspace_id: WS,
      path: "docs/moi.md",
      expected_version: { sha256: "", size: 0, mtime_ms: 0 },
      content: "# Mới\n",
    });
    expect(made.change_id).toMatch(/^chg_/);
    expect(host.send("file.read", { workspace_id: WS, path: "docs/moi.md" }).content).toBe("# Mới\n");
  });

  test("search finds lines by text or pattern and skips secrets", async () => {
    const host = await connect();
    const plain = host.send("file.search", { workspace_id: WS, query: "refresh", max_results: 10 });
    expect(plain.items.map((item) => item.path)).toContain("src/auth/session.ts");
    expect(plain.items.map((item) => item.path)).toContain("src/auth/guard.ts");
    expect(plain.truncated).toBe(false);
    const pattern = host.send("file.search", {
      workspace_id: WS,
      query: "refresh\\(",
      regex: true,
      glob: "src/**/*.ts",
      max_results: 10,
    });
    expect(pattern.items.map((item) => item.path)).toEqual(["src/auth/guard.ts", "src/auth/session.ts"]);
    const one = host.send("file.search", { workspace_id: WS, query: "refresh", max_results: 1 });
    expect(one.items).toHaveLength(1);
    expect(one.truncated).toBe(true);
    expect(
      host.send("file.search", { workspace_id: WS, query: "SESSION_SECRET", max_results: 10 }).items,
    ).toEqual([]);
  });

  test("search ignores case by default and respects case_sensitive", async () => {
    const host = await connect();
    const insensitive = host.send("file.search", {
      workspace_id: WS,
      query: "REFRESH",
      max_results: 10,
    });
    const hits = insensitive.items.map((item) => item.path);
    expect(hits).toContain("src/auth/session.ts");
    expect(hits).toContain("src/auth/guard.ts");
    const sensitive = host.send("file.search", {
      workspace_id: WS,
      query: "REFRESH",
      case_sensitive: true,
      max_results: 10,
    });
    expect(sensitive.items).toEqual([]);
    const pattern = host.send("file.search", {
      workspace_id: WS,
      query: "REFRESH\\(",
      regex: true,
      max_results: 10,
    });
    expect(pattern.items.map((item) => item.path)).toEqual([
      "src/auth/guard.ts",
      "src/auth/session.ts",
    ]);
    const strict = host.send("file.search", {
      workspace_id: WS,
      query: "refresh\\(",
      regex: true,
      case_sensitive: true,
      max_results: 10,
    });
    expect(strict.items.map((item) => item.path)).toEqual([
      "src/auth/guard.ts",
      "src/auth/session.ts",
    ]);
  });

  test("find ranks file-name matches before folder-only matches", async () => {
    const host = await connect();
    const found = host.send("file.find", { workspace_id: WS, query: "APP" });
    expect(found.items.map((item) => item.path)).toEqual([
      "src/app/AppShell.tsx",
      "src/app/Rail.tsx",
    ]);
    const one = host.send("file.find", { workspace_id: WS, query: "app", limit: 1 });
    expect(one.items.map((item) => item.path)).toEqual(["src/app/AppShell.tsx"]);
    // Tệp bị `.gitignore` bỏ qua không có trong kết quả.
    expect(host.send("file.find", { workspace_id: WS, query: "bundle.js" }).items).toEqual([]);
    const docs = host.send("file.find", { workspace_id: WS, query: "docs/" });
    expect(docs.items.map((item) => item.path)).toEqual([
      "docs/ke-hoach.html",
      "docs/khao-sat.md",
    ]);
    for (const params of [
      { workspace_id: WS, query: "" },
      { workspace_id: WS, query: "app", limit: 0 },
    ]) {
      try {
        host.send("file.find", params);
        throw new Error("expected invalid_params");
      } catch (error) {
        expect(error).toBeInstanceOf(RpcFailure);
        expect((error as RpcFailure).data.code).toBe("invalid_params");
      }
    }
  });

  test("preview returns a short-lived loopback address and refuses secrets", async () => {
    const host = await connect();
    const preview = host.send("file.preview.open", { workspace_id: WS, path: "web/index.html" });
    expect(preview.url).toStartWith("http://127.0.0.1:47831/preview/");
    expect(preview.url).toContain("web/index.html");
    expect(preview.expires_ms).toBeGreaterThan(START_MS);
    try {
      host.send("file.preview.open", { workspace_id: WS, path: ".env" });
      throw new Error("expected secret_file");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("secret_file");
    }
  });
});
