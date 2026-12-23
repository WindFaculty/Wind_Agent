/** Shared contract scenarios for `change.*` and change events. */
import { expect } from "bun:test";

import type { WorkspaceEvent } from "../../../src";
import { failure, newSession, type Scenario, watch } from "../suite";

export const changeScenarios: Scenario[] = [
  {
    name: "change: ghi tệp, đọc thay đổi, diff và hoàn tác",
    needs: [
      "file.read",
      "file.write",
      "file.list",
      "blob.read",
      "change.list",
      "change.get",
      "change.diff.get",
      "change.review",
      "change.file.list",
      "session.create",
    ],
    async run(context) {
      const { api, host } = context;
      const workspace_id = host.workspaceId;
      const original = await api.file.read({ workspace_id, path: "README.md" });
      const tree = await api.file.list({ workspace_id, path: "", depth: 3 });
      const topic = `workspace:${workspace_id}` as const;
      const events = await watch<WorkspaceEvent>(
        api,
        topic,
        tree.watermark,
        async () => (await api.file.list({ workspace_id, path: "", depth: 1 })).watermark,
      );

      const written = await api.file.write({
        workspace_id,
        path: "README.md",
        expected_version: original.version,
        content: "contract change\nsecond line\n",
      });
      const change_id = written.change_id;
      await events.wait(
        (event) =>
          event.type === "files.changed" &&
          event.data.source === "user" &&
          !event.data.external &&
          event.data.paths.includes("README.md"),
        "files.changed của lần ghi",
      );

      const change = await api.change.get({ change_id });
      expect(change.change_id).toBe(change_id);
      expect(change.workspace_id).toBe(workspace_id);
      expect(change.source).toBe("user");
      expect(change.review_state).toBe("unreviewed");
      expect(change.files).toHaveLength(1);
      const file = change.files[0];
      if (file === undefined) throw new Error("change.get không trả tệp");
      expect(file.path).toBe("README.md");
      expect(file.kind).toBe("modified");
      expect(file.binary).toBe(false);
      expect(file.added_lines + file.removed_lines).toBeGreaterThan(0);
      expect(file.hunks.length).toBeGreaterThan(0);
      expect(file.before).toBeDefined();
      expect(file.after).toBeDefined();

      const onlyFile = await api.change.get({ change_id, path: "README.md" });
      expect(onlyFile.files).toHaveLength(1);
      const noFile = await failure(
        () => api.change.get({ change_id, path: "khong/co.txt" }),
        "not_found",
      );
      expect(noFile.details?.path).toBe("khong/co.txt");

      const diff = await api.change.diff.get({ change_id, path: "README.md" });
      expect(diff.binary).toBe(false);
      const blob = await api.blob.read({ blob_id: diff.diff });
      expect(blob.encoding).toBe("utf8");
      expect(blob.data).toContain("--- a/README.md");
      expect(blob.data).toContain("+++ b/README.md");
      expect(blob.data).toContain("+contract change");

      const list = await api.change.list({ workspace_id, limit: 200 });
      expect(list.items.some((item) => item.change_id === change_id)).toBe(true);
      expect(list.watermark.epoch.length).toBeGreaterThan(0);
      const unreviewed = await api.change.list({
        workspace_id,
        review_state: "unreviewed",
        limit: 200,
      });
      expect(unreviewed.items.some((item) => item.change_id === change_id)).toBe(true);
      const kept = await api.change.list({ workspace_id, review_state: "kept", limit: 200 });
      expect(kept.items.some((item) => item.change_id === change_id)).toBe(false);

      const reviewed = await api.change.review({
        change_id,
        action: "revert",
        target: { kind: "all" },
      });
      expect(reviewed.reverted).toContain("README.md");
      expect(reviewed.conflicts).toEqual([]);
      const afterReview = reviewed.changes.find((item) => item.change_id === change_id);
      expect(afterReview?.review_state).toBe("reverted");
      expect(afterReview?.files[0]?.review_state).toBe("reverted");
      const reviewEvent = await events.wait(
        (event) =>
          event.type === "review.changed" &&
          event.data.change_id === change_id &&
          event.data.review_state === "reverted",
        "review.changed reverted",
      );
      if (reviewEvent.type !== "review.changed") throw new Error("loại sự kiện sai");
      expect(reviewEvent.data.files[0]?.path).toBe("README.md");
      await events.wait(
        (event) =>
          event.type === "files.changed" &&
          event.data.source === "revert" &&
          !event.data.external &&
          event.data.paths.includes("README.md"),
        "files.changed revert",
      );
      const restored = await api.file.read({ workspace_id, path: "README.md" });
      expect(restored.content).toBe(original.content);

      const noTarget = await failure(
        () => api.change.review({ action: "keep", target: { kind: "all" } }),
        "invalid_params",
      );
      expect(noTarget.details?.field).toBe("change_id");
      await failure(
        () =>
          api.change.review({
            change_id: "chg_khong_co",
            action: "keep",
            target: { kind: "all" },
          }),
        "not_found",
      );
      await failure(() => api.change.list({ workspace_id: "ws_khong_co" }), "not_found");

      const sessionId = await newSession(context);
      const sessionFiles = await api.change.file.list({ session_id: sessionId });
      expect(sessionFiles.items).toEqual([]);
      expect(sessionFiles.watermark.epoch.length).toBeGreaterThan(0);
      await failure(() => api.change.file.list({ session_id: "ses_khong_co" }), "not_found");
    },
  },
];
