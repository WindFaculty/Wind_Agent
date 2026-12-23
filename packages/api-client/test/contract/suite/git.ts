/** Shared contract scenarios for `git.*` and `worktree.*`. */
import { expect } from "bun:test";

import { failure, type Scenario } from "../suite";

export const gitScenarios: Scenario[] = [
  {
    name: "git: trạng thái, commit, push và lỗi tiếng Việt",
    needs: [
      "git.status",
      "git.commit.create",
      "git.push",
      "git.continue",
      "git.pr.draft",
      "blob.read",
    ],
    async run({ api, host }) {
      const workspace_id = host.workspaceId;
      const before = await api.git.status({ workspace_id });
      expect(before.is_repo).toBe(true);
      expect(before.root.length).toBeGreaterThan(0);
      expect(before.branch?.length ?? 0).toBeGreaterThan(0);
      expect(before.detached).toBe(false);
      expect(before.staged.length).toBeGreaterThan(0);
      expect(before.watermark.epoch.length).toBeGreaterThan(0);

      const committed = await api.git.commit.create({
        workspace_id,
        message: "contract: thay đổi thử",
      });
      expect(committed.ok).toBe(true);
      expect(committed.commit_sha).toHaveLength(40);
      expect(committed.hook_failed).toBe(false);
      expect(committed.failure_saved).toBe(false);
      expect(committed.output_truncated).toBe(false);
      expect(committed.staged_files.length).toBeGreaterThan(0);
      const output = await api.blob.read({ blob_id: committed.output });
      expect(output.encoding).toBe("utf8");
      expect(output.total_bytes).toBeGreaterThan(0);
      expect(output.data).toContain("contract: thay đổi thử");

      const after = await api.git.status({ workspace_id });
      expect(after.head_sha).toBe(committed.commit_sha);
      expect(after.staged).toEqual([]);
      expect(after.commit_failure ?? null).toBeNull();

      const nothing = await failure(
        () => api.git.commit.create({ workspace_id, message: "không có gì" }),
        "invalid_state",
      );
      expect(nothing.message).toContain("stage");
      const stalled = await failure(() => api.git.continue({ workspace_id }), "invalid_state");
      expect(stalled.message).toContain("Không");

      const base = await failure(
        () => api.git.pr.draft({ workspace_id, base: "  " }),
        "invalid_params",
      );
      expect(base.details?.field).toBe("base");
      const lease = await failure(
        () => api.git.push({ workspace_id, mode: "force_with_lease" }),
        "invalid_params",
      );
      expect(lease.details?.field).toBe("confirm");

      const pushed = await api.git.push({ workspace_id });
      expect(pushed.ok).toBe(true);
      expect(pushed.rejected).toBe(false);
      expect(pushed.mode).toBe("normal");
      const pushOutput = await api.blob.read({ blob_id: pushed.output });
      expect(pushOutput.total_bytes).toBeGreaterThan(0);
      const clean = await api.git.status({ workspace_id });
      expect(clean.ahead).toBe(0);
    },
  },
  {
    name: "worktree: danh sách, xem trước dọn và xoá an toàn",
    needs: ["worktree.list", "worktree.cleanup.preview", "worktree.cleanup.apply"],
    async run({ api, host }) {
      const workspace_id = host.workspaceId;
      const listed = await api.worktree.list({ workspace_id });
      expect(listed.generated_ms).toBeGreaterThan(0);
      for (const entry of listed.items) {
        expect(entry.workspace_id).toBe(workspace_id);
        expect(entry.path.length).toBeGreaterThan(0);
        expect(["creating", "ready", "merging", "discarded", "leftover"]).toContain(entry.state);
      }
      const all = await api.worktree.list({});
      expect(all.items.length).toBeGreaterThanOrEqual(listed.items.length);

      const preview = await api.worktree.cleanup.preview({});
      expect(preview.generated_ms).toBeGreaterThan(0);
      expect(preview.rules.older_than_days).toBe(0);
      expect(preview.rules.states).toEqual(["leftover", "discarded"]);
      expect(preview.rules.include_dirty).toBe(false);
      expect(preview.total_eligible_bytes).toBeGreaterThanOrEqual(0);
      for (const id of preview.eligible_ids) {
        const item = preview.items.find((entry) => entry.worktree_id === id);
        expect(item?.eligible).toBe(true);
      }
      const strict = await api.worktree.cleanup.preview({
        older_than_days: 7,
        include_dirty: true,
        workspace_id,
      });
      expect(strict.rules.older_than_days).toBe(7);
      expect(strict.rules.include_dirty).toBe(true);
      expect(strict.rules.workspace_id).toBe(workspace_id);

      const empty = await failure(
        () => api.worktree.cleanup.apply({ worktree_ids: [] }),
        "invalid_params",
      );
      expect(empty.details?.field).toBe("worktree_ids");
      const missing = await api.worktree.cleanup.apply({ worktree_ids: ["wt_khong_co"] });
      expect(missing.deleted).toEqual([]);
      expect(missing.kept).toEqual([]);
      expect(missing.failed).toEqual([
        { worktree_id: "wt_khong_co", error: "Không tìm thấy worktree." },
      ]);
    },
  },
];
