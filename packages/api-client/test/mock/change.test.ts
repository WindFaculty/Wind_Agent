import { describe, expect, test } from "bun:test";

import type { Change, ChangeNote } from "../../src/generated/types";
import { RpcFailure, connect } from "./harness";

const WS = "ws_mock";

function designSessionId(host: Awaited<ReturnType<typeof connect>>): string {
  const design = host
    .send("session.list", { workspace_id: WS })
    .items.find((session) => session.title === "Làm lại giao diện");
  return design?.session_id ?? "";
}

function readBlob(host: Awaited<ReturnType<typeof connect>>, blobId: string): string {
  return host.send("blob.read", { blob_id: blobId }).data;
}

describe("changes", () => {
  test("a diff holds only the lines that changed, also between repeated lines", async () => {
    const host = await connect();
    const path = "src/lap-lai.ts";
    const lines = ["{", "  a();", "}", "", "{", "  a();", "}", "", "{", "  a();", "}", ""];
    const { version } = host.send("file.write", {
      workspace_id: WS,
      path,
      content: lines.join("\n"),
      expected_version: { sha256: "", size: 0, mtime_ms: 0 },
    });
    const { change_id } = host.send("file.write", {
      workspace_id: WS,
      path,
      content: [...lines.slice(0, 5), "  b();", ...lines.slice(6)].join("\n"),
      expected_version: version,
    });
    const diff = readBlob(host, host.send("change.diff.get", { change_id, path }).diff);
    const changed = diff.split("\n").filter((line) => /^[+-](?![+-])/.test(line));
    expect(changed).toEqual(["-  a();", "+  b();"]);
    const summary = host.send("change.list", { workspace_id: WS }).items[0];
    expect(summary).toMatchObject({ change_id, added_lines: 1, removed_lines: 1 });
  });

  test("change sets list with summaries and read back with a unified diff", async () => {
    const host = await connect();
    const list = host.send("change.list", { workspace_id: WS });
    expect(list.items).toHaveLength(2);
    expect(list.items[0]?.created_ms).toBeGreaterThan(list.items[1]?.created_ms ?? 0);
    const newest = list.items[0] as (typeof list.items)[number];
    expect(newest.files.map((file) => file.path)).toEqual([
      "src/app/AppShell.tsx",
      "src/app/Rail.tsx",
    ]);
    expect(newest.added_lines).toBeGreaterThanOrEqual(0);

    const change = host.send("change.get", { change_id: newest.change_id });
    expect(change.files).toHaveLength(2);
    expect(change.files[0]?.hunks.length).toBeGreaterThan(0);
    expect(change.files[0]?.before).toBeDefined();
    expect(change.files[0]?.after).toBeDefined();
    const diff = host.send("change.diff.get", {
      change_id: newest.change_id,
      path: "src/app/AppShell.tsx",
    });
    expect(diff.binary).toBe(false);
    const text = readBlob(host, diff.diff);
    expect(text).toContain("--- a/src/app/AppShell.tsx");
    expect(text).toContain("+++ b/src/app/AppShell.tsx");
    expect(text).toContain("@@");
    expect(text).toContain("+      <TopBar />".slice(1));

    const one = host.send("change.get", { change_id: newest.change_id, path: "src/app/Rail.tsx" });
    expect(one.files.map((file) => file.path)).toEqual(["src/app/Rail.tsx"]);
  });

  test("the files of a session are grouped by path with the latest change", async () => {
    const host = await connect();
    const sessionId = designSessionId(host);
    const files = host.send("change.file.list", { session_id: sessionId });
    expect(files.items.map((item) => item.path)).toEqual([
      "src/app/AppShell.tsx",
      "src/app/Rail.tsx",
      "docs/ke-hoach.html",
      "docs/khao-sat.md",
    ]);
    expect(files.items.find((item) => item.path === "docs/khao-sat.md")?.kind).toBe("modified");
    expect(files.watermark.seq).toBeGreaterThanOrEqual(0);
    try {
      host.send("change.file.list", { session_id: "ses_khong_co" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
  });

  test("a change made in a long turn is found from its history item", async () => {
    const host = await connect({ scenario: "long_task" });
    const session = host.newSession("Việc dài");
    host.startTurn(session);
    host.advance(30_000);
    const record = host.send("session.get", { session_id: session });
    const item = record.items.find((entry) => entry.body.type === "change");
    if (item?.body.type !== "change") throw new Error("expected a change item");
    const change = host.send("change.get", { change_id: item.body.change_id });
    expect(change.files.map((file) => file.path)).toEqual(["src/auth/session.ts"]);
    const diff = host.send("change.diff.get", {
      change_id: item.body.change_id,
      path: "src/auth/session.ts",
    });
    expect(readBlob(host, diff.diff)).toContain("src/auth/session.ts");
    const files = host.send("change.file.list", { session_id: session });
    expect(files.items.map((entry) => entry.path)).toContain("src/auth/session.ts");
  });

  test("reviewing keeps or reverts files, changes the files on disk and sends events", async () => {
    const host = await connect();
    const list = host.send("change.list", { workspace_id: WS });
    host.send("event.subscribe", {
      topics: [{ topic: `workspace:${WS}`, since: list.watermark }],
    });
    const newest = list.items[0];
    const older = list.items[1];
    if (!newest || !older) throw new Error("expected seeded changes");

    const kept = host.send("change.review", {
      change_id: older.change_id,
      action: "keep",
      target: { kind: "files", paths: ["docs/khao-sat.md"] },
    });
    expect(kept.reverted).toEqual([]);
    expect(kept.changes[0]?.files.find((file) => file.path === "docs/khao-sat.md")?.review_state).toBe(
      "kept",
    );
    expect(kept.changes[0]?.review_state).toBe("partial");
    const reviewEvent = host.events
      .filter((event) => event.topic === `workspace:${WS}` && event.type === "review.changed")
      .map((event) => event.data as Change);
    expect(reviewEvent.at(-1)?.review_state).toBe("partial");

    const before = host.send("file.read", { workspace_id: WS, path: "src/app/AppShell.tsx" }).content;
    expect(before).toContain("<TopBar />");
    const reverted = host.send("change.review", {
      change_id: newest.change_id,
      action: "revert",
      target: { kind: "all" },
    });
    expect(reverted.reverted.sort()).toEqual(["src/app/AppShell.tsx", "src/app/Rail.tsx"]);
    expect(reverted.changes[0]?.review_state).toBe("reverted");
    const after = host.send("file.read", { workspace_id: WS, path: "src/app/AppShell.tsx" }).content;
    expect(after).not.toContain("<TopBar />");
    const stored = host.send("change.get", { change_id: newest.change_id });
    expect(after).toBe(readBlob(host, stored.files[0]?.before ?? ""));
    const filesChanged = host.events
      .filter((event) => event.topic === `workspace:${WS}` && event.type === "files.changed")
      .map((event) => event.data as { paths: string[]; source: string; external: boolean });
    expect(filesChanged.at(-1)).toEqual({
      paths: ["src/app/AppShell.tsx", "src/app/Rail.tsx"],
      source: "revert",
      external: false,
    });

    // Reverting a created file removes it.
    const removed = host.send("change.review", {
      change_id: older.change_id,
      action: "revert",
      target: { kind: "files", paths: ["docs/ke-hoach.html"] },
    });
    expect(removed.reverted).toEqual(["docs/ke-hoach.html"]);
    try {
      host.send("file.read", { workspace_id: WS, path: "docs/ke-hoach.html" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
    // One file kept and the other reverted: the change set is only partly reverted.
    expect(host.send("change.get", { change_id: older.change_id }).review_state).toBe("partial");
    expect(
      host
        .send("change.get", { change_id: older.change_id })
        .files.find((file) => file.path === "docs/ke-hoach.html")?.review_state,
    ).toBe("reverted");
  });

  test("a file saved from the editor shows up as a change of the user", async () => {
    const host = await connect();
    const read = host.send("file.read", { workspace_id: WS, path: "src/auth/session.ts" });
    const saved = host.send("file.write", {
      workspace_id: WS,
      path: "src/auth/session.ts",
      expected_version: read.version,
      content: `${read.content}export const edited = true;\n`,
    });
    const list = host.send("change.list", { workspace_id: WS });
    const mine = list.items.find((item) => item.change_id === saved.change_id);
    expect(mine).toMatchObject({ source: "user", review_state: "unreviewed" });
    expect(mine?.files.map((file) => file.path)).toEqual(["src/auth/session.ts"]);
    const diff = host.send("change.diff.get", {
      change_id: saved.change_id,
      path: "src/auth/session.ts",
    });
    expect(readBlob(host, diff.diff)).toContain("+export const edited = true;");
    const reverted = host.send("change.review", {
      change_id: saved.change_id,
      action: "revert",
      target: { kind: "all" },
    });
    expect(reverted.reverted).toEqual(["src/auth/session.ts"]);
    expect(host.send("file.read", { workspace_id: WS, path: "src/auth/session.ts" }).content).toBe(
      read.content,
    );
  });

  test("review refuses a call without a target change and unknown ids", async () => {
    const host = await connect();
    try {
      host.send("change.review", { action: "keep", target: { kind: "all" } });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
    try {
      host.send("change.get", { change_id: "chg_none" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
  });
});

describe("review notes", () => {
  test("notes list by file and change, and anchor by line or quote", async () => {
    const host = await connect();
    const all = host.send("change.note.list", { workspace_id: WS });
    expect(all.items).toHaveLength(3);
    const onWeb = host.send("change.note.list", { workspace_id: WS, path: "web/index.html" });
    expect(onWeb.items).toHaveLength(1);
    expect(onWeb.items[0]?.anchor).toEqual({
      kind: "quote",
      quote: {
        exact: "Giao việc bằng lời, xem kết quả ngay",
        suffix: " Bạn nói điều mình cần.",
        selector: "h1",
      },
    });
    const changeId =
      host
        .send("change.list", { workspace_id: WS })
        .items.find((item) => item.files.some((file) => file.path === "docs/khao-sat.md"))
        ?.change_id ?? "";
    const withChange = host.send("change.note.list", { workspace_id: WS, change_id: changeId });
    expect(withChange.items).toHaveLength(1);
    expect(withChange.items[0]?.anchor.kind).toBe("line");
    expect(all.watermark.seq).toBeGreaterThanOrEqual(0);
  });

  test("adding, updating, resolving and deleting a note changes state and sends events", async () => {
    const host = await connect();
    const list = host.send("change.note.list", { workspace_id: WS });
    host.send("event.subscribe", {
      topics: [{ topic: `workspace:${WS}`, since: list.watermark }],
    });
    const added = host.send("change.note.add", {
      workspace_id: WS,
      path: "docs/khao-sat.md",
      anchor: { kind: "line", range: { start_line: 3, end_line: 3 } },
      body: "Thêm một ví dụ cho mục này.",
    });
    expect(added).toMatchObject({ resolved: false, outdated: false, revision: 1 });
    expect(host.send("change.note.list", { workspace_id: WS }).items).toHaveLength(4);
    const addedEvent = host.events.find(
      (event) => event.topic === `workspace:${WS}` && event.type === "note.added",
    );
    expect((addedEvent?.data as ChangeNote | undefined)?.note_id).toBe(added.note_id);

    const updated = host.send("change.note.update", {
      note_id: added.note_id,
      expected_revision: 1,
      body: "Đã sửa lại nội dung ghi chú.",
      anchor: { kind: "quote", quote: { exact: "## Giữ lại", selector: "h2" } },
    });
    expect(updated).toMatchObject({ revision: 2, body: "Đã sửa lại nội dung ghi chú." });
    expect(updated.anchor).toEqual({ kind: "quote", quote: { exact: "## Giữ lại", selector: "h2" } });

    try {
      host.send("change.note.resolve", {
        note_id: added.note_id,
        expected_revision: 1,
        resolved: true,
      });
      throw new Error("expected conflict");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("conflict");
      expect((error as RpcFailure).data.details?.current_revision).toBe(2);
    }
    const resolved = host.send("change.note.resolve", {
      note_id: added.note_id,
      expected_revision: 2,
      resolved: true,
    });
    expect(resolved).toMatchObject({ resolved: true, revision: 3 });

    host.send("change.note.delete", { note_id: added.note_id, expected_revision: 3 });
    const deletedEvent = host.events.find(
      (event) => event.topic === `workspace:${WS}` && event.type === "note.deleted",
    );
    expect(deletedEvent?.data).toEqual({ note_id: added.note_id });
    expect(host.send("change.note.list", { workspace_id: WS }).items).toHaveLength(3);
  });

  test("notes refuse empty text and unknown files", async () => {
    const host = await connect();
    try {
      host.send("change.note.add", {
        workspace_id: WS,
        path: "docs/khao-sat.md",
        anchor: { kind: "line", range: { start_line: 1, end_line: 1 } },
        body: "   ",
      });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
    try {
      host.send("change.note.add", {
        workspace_id: WS,
        path: "khong/co.md",
        anchor: { kind: "line", range: { start_line: 1, end_line: 1 } },
        body: "Ghi chú.",
      });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
    const ok = host.send("change.note.add", {
      workspace_id: WS,
      path: "README.md",
      anchor: { kind: "quote", quote: { exact: "WindAgent V2" } },
      body: "Tên dự án.",
    });
    expect(ok.anchor.kind).toBe("quote");
  });
});

describe("checkpoints", () => {
  test("listing and diffing checkpoints follows the registry", async () => {
    const host = await connect();
    const list = host.send("checkpoint.list", { workspace_id: WS });
    expect(list.items.map((item) => item.kind)).toEqual(["rescue", "turn_end", "turn_start"]);
    const end = list.items.find((item) => item.kind === "turn_end");
    const start = list.items.find((item) => item.kind === "turn_start");
    if (!end || !start) throw new Error("expected seeded checkpoints");
    expect(end.files_changed).toBe(2);
    const diff = host.send("checkpoint.diff", { workspace_id: WS, checkpoint_id: end.checkpoint_id });
    expect(diff.files.map((file) => file.path)).toEqual(["docs/khao-sat.md", "docs/ke-hoach.html"]);
    const pair = host.send("checkpoint.diff", {
      workspace_id: WS,
      checkpoint_id: end.checkpoint_id,
      against: { kind: "checkpoint", checkpoint_id: start.checkpoint_id },
    });
    expect(pair.files).toHaveLength(2);
    const another = host.send("checkpoint.diff", {
      workspace_id: WS,
      checkpoint_id: end.checkpoint_id,
      against: { kind: "working_tree" },
    });
    expect(another.files).toHaveLength(2);
    try {
      host.send("checkpoint.diff", { workspace_id: WS, checkpoint_id: "ckp_none" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
  });

  test("restoring files puts the old content back and records a rescue checkpoint", async () => {
    const host = await connect();
    const list = host.send("checkpoint.list", { workspace_id: WS });
    host.send("event.subscribe", {
      topics: [{ topic: `workspace:${WS}`, since: host.send("change.list", { workspace_id: WS }).watermark }],
    });
    const end = list.items.find((item) => item.kind === "turn_end");
    if (!end) throw new Error("expected a turn-end checkpoint");
    const current = host.send("file.read", { workspace_id: WS, path: "docs/khao-sat.md" });
    const saved = host.send("file.write", {
      workspace_id: WS,
      path: "docs/khao-sat.md",
      expected_version: current.version,
      content: "# Bản nháp\n",
    });
    expect(saved.change_id).toMatch(/^chg_/);
    const restored = host.send("checkpoint.restore", {
      workspace_id: WS,
      checkpoint_id: end.checkpoint_id,
      scope: "files",
      files: ["docs/khao-sat.md"],
    });
    expect(restored.rescue_checkpoint_id).toMatch(/^ckp_/);
    expect(restored.cutoff_seq).toBeUndefined();
    const content = host.send("file.read", { workspace_id: WS, path: "docs/khao-sat.md" }).content;
    expect(content).toContain("# Khảo sát giao diện cũ");
    expect(content).not.toContain("## Bỏ");
    expect(content).not.toBe("# Bản nháp\n");
    const after = host.send("checkpoint.list", { workspace_id: WS });
    expect(after.items[0]?.checkpoint_id).toBe(restored.rescue_checkpoint_id);
    expect(after.items[0]?.kind).toBe("rescue");
    const filesChanged = host.events
      .filter((event) => event.topic === `workspace:${WS}` && event.type === "files.changed")
      .map((event) => event.data as { paths: string[]; source: string });
    expect(filesChanged.some((event) => event.source === "revert")).toBe(true);
    expect(after.items.length).toBe(list.items.length + 1);
  });

  test("restoring the conversation drops newer items and needs a session", async () => {
    const host = await connect();
    const sessionId = designSessionId(host);
    const before = host.send("session.get", { session_id: sessionId });
    host.send("event.subscribe", {
      topics: [{ topic: `session:${sessionId}`, since: before.watermark }],
    });
    const start = host
      .send("checkpoint.list", { workspace_id: WS })
      .items.find((item) => item.kind === "turn_start");
    if (!start) throw new Error("expected a turn-start checkpoint");
    const restored = host.send("checkpoint.restore", {
      workspace_id: WS,
      checkpoint_id: start.checkpoint_id,
      scope: "conversation",
      session_id: sessionId,
    });
    expect(restored.cutoff_seq).toBe(2);
    const after = host.send("session.get", { session_id: sessionId });
    expect(after.items.length).toBeLessThan(before.items.length);
    expect(
      host.events.some(
        (event) => event.topic === `session:${sessionId}` && event.type === "item.removed",
      ),
    ).toBe(true);
    try {
      host.send("checkpoint.restore", {
        workspace_id: WS,
        checkpoint_id: start.checkpoint_id,
        scope: "conversation",
      });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
  });

  test("restoring waits while a turn holds the workspace", async () => {
    const host = await connect();
    const session = host.newSession("Đang chạy");
    host.startTurn(session);
    const end = host
      .send("checkpoint.list", { workspace_id: WS })
      .items.find((item) => item.kind === "turn_end");
    try {
      host.send("checkpoint.restore", {
        workspace_id: WS,
        checkpoint_id: end?.checkpoint_id ?? "",
        scope: "files",
      });
      throw new Error("expected workspace_busy");
    } catch (error) {
      expect(error).toBeInstanceOf(RpcFailure);
      expect((error as RpcFailure).data.code).toBe("workspace_busy");
    }
    host.advance(30_000);
  });
});
