import { describe, expect, test } from "bun:test";

import type { UsageCall } from "../../src/generated/types";
import { RpcFailure, connect } from "./harness";

const WS = "ws_mock";

function blob(host: Awaited<ReturnType<typeof connect>>, id: string): string {
  return host.send("blob.read", { blob_id: id }).data;
}

describe("git", () => {
  test("status shows the sample repository", async () => {
    const host = await connect();
    const status = host.send("git.status", { workspace_id: WS });
    expect(status).toMatchObject({
      workspace_id: WS,
      is_repo: true,
      root: "D:/du-an/Wind_Agent",
      branch: "feat/ui-redesign",
      detached: false,
      ahead: 2,
      behind: 0,
    });
    expect(status.head_sha).toHaveLength(40);
    expect(status.staged.map((entry) => entry.path)).toEqual(["docs/khao-sat.md"]);
    expect(status.unstaged.map((entry) => entry.path)).toEqual([
      "src/app/AppShell.tsx",
      "src/chat/Composer.tsx",
    ]);
    expect(status.untracked).toEqual(["docs/ke-hoach.html"]);
    expect(status.conflicts).toEqual([]);
    expect(status.watermark.seq).toBeGreaterThanOrEqual(0);
  });

  test("a commit moves the branch and a WIP message fails through the hook", async () => {
    const host = await connect();
    const failed = host.send("git.commit.create", { workspace_id: WS, message: "WIP: thử nhanh" });
    expect(failed).toMatchObject({ ok: false, hook_failed: true, failure_saved: true });
    expect(failed.commit_sha).toBeUndefined();
    expect(blob(host, failed.output)).toContain("pre-commit hook");
    const afterFailure = host.send("git.status", { workspace_id: WS });
    expect(afterFailure.commit_failure).toMatchObject({ message: "WIP: thử nhanh", staged_files: 1 });
    expect(afterFailure.staged).toHaveLength(1);

    const fixed = host.send("git.fix.commit", { workspace_id: WS });
    expect(fixed.prompt).toContain("hook");
    expect(fixed.model_ref).toEqual({ provider_id: "openrouter", model_id: "claude-sonnet" });
    expect(fixed.warnings).toEqual([]);
    const session = host.send("session.get", { session_id: fixed.session_id });
    expect(session.session.title).toBe("Sửa lỗi commit");
    expect(session.turns.map((turn) => turn.turn_id)).toContain(fixed.turn_id);
    expect(session.items[0]?.body).toMatchObject({ type: "user_message" });

    const done = host.send("git.commit.create", {
      workspace_id: WS,
      message: "docs: cập nhật báo cáo khảo sát",
    });
    expect(done.ok).toBe(true);
    expect(done.commit_sha).toHaveLength(40);
    expect(done.staged_files).toHaveLength(1);
    expect(blob(host, done.output)).toContain("docs: cập nhật báo cáo khảo sát");
    const status = host.send("git.status", { workspace_id: WS });
    expect(status).toMatchObject({ head_sha: done.commit_sha, ahead: 3 });
    expect(status.staged).toEqual([]);
    expect(status.commit_failure).toBeUndefined();
  });

  test("push resets the lead and force-with-lease needs confirmation", async () => {
    const host = await connect();
    host.send("git.commit.create", { workspace_id: WS, message: "feat: thêm trang máy ảo" });
    const pushed = host.send("git.push", { workspace_id: WS });
    expect(pushed).toMatchObject({ ok: true, rejected: false, mode: "normal" });
    expect(blob(host, pushed.output)).toContain("feat/ui-redesign");
    expect(host.send("git.status", { workspace_id: WS }).ahead).toBe(0);
    try {
      host.send("git.push", { workspace_id: WS, mode: "force_with_lease" });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
      expect((error as RpcFailure).data.details?.field).toBe("confirm");
    }
    const forced = host.send("git.push", {
      workspace_id: WS,
      mode: "force_with_lease",
      confirm: true,
    });
    expect(forced).toMatchObject({ ok: true, mode: "force_with_lease" });
  });

  test("continuing without a paused operation is refused", async () => {
    const host = await connect();
    try {
      host.send("git.continue", { workspace_id: WS });
      throw new Error("expected invalid_state");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_state");
    }
  });

  test("drafts use the Git AI model, can be overridden and are recorded in usage", async () => {
    const host = await connect();
    const list = host.send("usage.call.list", {
      from_ms: 0,
      to_ms: Number.MAX_SAFE_INTEGER,
    });
    host.send("event.subscribe", { topics: [{ topic: "model", since: list.watermark }] });
    const draft = host.send("git.commit.draft", { workspace_id: WS });
    expect(draft.message).toContain("docs:");
    expect(draft.prompt).toContain("docs/khao-sat.md");
    expect(draft.model_ref).toEqual({ provider_id: "openrouter", model_id: "claude-sonnet" });
    const override = { provider_id: "anthropic", model_id: "claude-opus-5-6" };
    const pr = host.send("git.pr.draft", {
      workspace_id: WS,
      base: "main",
      model_ref: override,
    });
    expect(pr.model_ref).toEqual(override);
    expect(pr.title).toContain("feat/ui-redesign");
    expect(pr.body).toContain("feat/ui-redesign");
    const recorded = host.events
      .filter((event) => event.topic === "model" && event.type === "usage.recorded")
      .map((event) => event.data as UsageCall);
    expect(recorded).toHaveLength(2);
    expect(recorded[1]?.model_id).toBe("claude-opus-5-6");
    expect(recorded[1]?.caller).toEqual({ kind: "system" });
    expect(
      host.send("usage.call.list", {
        from_ms: 0,
        to_ms: Number.MAX_SAFE_INTEGER,
        model_id: "claude-opus-5-6",
      }).total,
    ).toBe(2);
  });

  test("CI runs list, read their log and start a fix worker", async () => {
    const host = await connect();
    const runs = host.send("git.ci.list", { workspace_id: WS });
    expect(runs.available).toBe(true);
    expect(runs.items.map((run) => run.run_id)).toEqual(["18473920115", "18472010402"]);
    expect(runs.items[0]).toMatchObject({
      conclusion: "failure",
      status: "completed",
      head_branch: "feat/ui-redesign",
    });
    expect(host.send("git.ci.list", { workspace_id: WS, limit: 1 }).items).toHaveLength(1);
    const log = host.send("git.ci.log", { workspace_id: WS, run_id: "18473920115" });
    expect(log.ok).toBe(true);
    expect(blob(host, log.output)).toContain("lỗi: thanh cuộc gọi");
    try {
      host.send("git.ci.log", { workspace_id: WS, run_id: "999" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
    const workspaces = host.send("workspace.list", {});
    host.send("event.subscribe", {
      topics: [{ topic: "workspaces", since: workspaces.watermark }],
    });
    const fix = host.send("git.ci.fix", { workspace_id: WS, run_id: "18473920115" });
    expect(fix.run_id).toMatch(/^orc_/);
    const run = host.send("orchestration.run.get", { run_id: fix.run_id });
    expect(run.run.objective).toBe("Sửa CI run 18473920115");
    const worker = run.tasks[0]?.workers[0];
    expect(worker?.worker_id).toBe(fix.worker_id);
    expect(worker?.task_id).toBe(fix.task_id);
    expect(worker?.session_id).toBe(fix.session_id);
    expect(worker?.state).toBe("running");
    const updated = host.events
      .filter((event) => event.topic === "workspaces" && event.type === "workspace.updated")
      .map((event) => event.data as { running_worker_count: number });
    expect(updated.at(-1)?.running_worker_count).toBe(4);
  });
});

describe("worktrees", () => {
  test("listing shows registry state, Git facts and who uses each worktree", async () => {
    const host = await connect();
    const list = host.send("worktree.list", { workspace_id: WS });
    expect(list.items.map((entry) => entry.worktree_id)).toEqual([
      "wt_000001",
      "wt_000003",
      "wt_000002",
      "wt_000004",
    ]);
    const active = list.items.find((entry) => entry.worktree_id === "wt_000001");
    expect(active).toMatchObject({ state: "ready", in_use: true, exists: true });
    expect(active?.worker_id).toBeDefined();
    expect(active?.orchestration_run_id).toBeDefined();
    const leftover = list.items.find((entry) => entry.worktree_id === "wt_000002");
    expect(leftover?.age_ms).toBeGreaterThanOrEqual(5 * 86_400_000);
    expect(leftover?.git?.branch).toBe("old/redesign");
    expect(list.generated_ms).toBeGreaterThan(0);
  });

  test("preview marks eligible worktrees and explains the others", async () => {
    const host = await connect();
    const preview = host.send("worktree.cleanup.preview", { workspace_id: WS });
    expect(preview.rules).toMatchObject({
      older_than_days: 0,
      states: ["leftover", "discarded"],
      include_dirty: false,
    });
    expect(preview.eligible_ids).toEqual(["wt_000002"]);
    expect(preview.total_eligible_bytes).toBe(1_310_720_000);
    const byId = new Map(preview.items.map((entry) => [entry.worktree_id, entry]));
    expect(byId.get("wt_000002")?.eligible).toBe(true);
    expect(byId.get("wt_000001")?.keep_reason).toBe("in_use");
    expect(byId.get("wt_000003")?.keep_reason).toBe("unmerged_commits");
    expect(byId.get("wt_000004")?.keep_reason).toBe("active_state");
    const old = host.send("worktree.cleanup.preview", {
      workspace_id: WS,
      older_than_days: 30,
    });
    expect(old.eligible_ids).toEqual([]);
    const narrow = host.send("worktree.cleanup.preview", {
      workspace_id: WS,
      states: ["discarded"],
      include_dirty: true,
    });
    // A dirty worktree is still kept while it has unmerged commits.
    expect(narrow.eligible_ids).toEqual([]);
  });

  test("apply deletes only the safe ids and reports kept and failed ones", async () => {
    const host = await connect();
    const result = host.send("worktree.cleanup.apply", {
      worktree_ids: ["wt_000002", "wt_000003", "wt_000001", "wt_missing"],
    });
    expect(result.deleted).toEqual(["wt_000002"]);
    expect(result.kept.map((entry) => entry.worktree_id)).toEqual(["wt_000003", "wt_000001"]);
    expect(result.kept.find((entry) => entry.worktree_id === "wt_000003")).toMatchObject({
      reason: "unmerged_commits",
      unmerged_commits: 1,
    });
    expect(result.kept.find((entry) => entry.worktree_id === "wt_000003")?.detail).toContain(
      "chưa gộp",
    );
    expect(result.kept.find((entry) => entry.worktree_id === "wt_000001")?.reason).toBe("in_use");
    expect(result.failed).toEqual([
      { worktree_id: "wt_missing", error: "Không tìm thấy worktree." },
    ]);
    const after = host.send("worktree.list", { workspace_id: WS });
    expect(after.items.map((entry) => entry.worktree_id)).toEqual([
      "wt_000001",
      "wt_000003",
      "wt_000004",
    ]);
    try {
      host.send("worktree.cleanup.apply", { worktree_ids: [] });
      throw new Error("expected invalid_params");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("invalid_params");
    }
  });
});
