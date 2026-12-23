/** Shared contract scenarios for `checkpoint.*`. */
import { expect } from "bun:test";

import type { WorkspaceEvent } from "../../../src";
import { failure, type Scenario, watch } from "../suite";

export const checkpointScenarios: Scenario[] = [
  {
    name: "checkpoint: liệt kê, so sánh và khôi phục tệp",
    needs: [
      "checkpoint.list",
      "checkpoint.diff",
      "checkpoint.restore",
      "file.read",
      "file.write",
      "file.list",
    ],
    host: "checkpoint",
    async run({ api, host }) {
      const workspace_id = host.workspaceId;
      const list = await api.checkpoint.list({ workspace_id });
      expect(list.items.length).toBeGreaterThanOrEqual(2);
      for (const item of list.items) {
        expect(typeof item.checkpoint_id).toBe("string");
        expect(item.session_id.length).toBeGreaterThan(0);
        expect(item.turn_id.length).toBeGreaterThan(0);
        expect(["turn_start", "turn_end", "rescue"]).toContain(item.kind);
        expect(item.files_changed).toBeGreaterThanOrEqual(0);
        expect(item.ignored_skipped).toBeGreaterThanOrEqual(0);
      }
      const start = list.items.find((item) => item.kind === "turn_start");
      const end = list.items.find((item) => item.kind === "turn_end");
      if (start === undefined || end === undefined) {
        throw new Error("thiếu checkpoint turn_start hoặc turn_end");
      }

      const diff = await api.checkpoint.diff({ workspace_id, checkpoint_id: end.checkpoint_id });
      expect(diff.files.length).toBeGreaterThan(0);
      for (const file of diff.files) {
        expect(file.path.length).toBeGreaterThan(0);
        expect(["created", "modified", "deleted"]).toContain(file.kind);
        expect(file.added_lines).toBeGreaterThanOrEqual(0);
        expect(file.removed_lines).toBeGreaterThanOrEqual(0);
      }
      const target = diff.files[0];
      if (target === undefined) throw new Error("checkpoint.diff không trả tệp");
      const paired = await api.checkpoint.diff({
        workspace_id,
        checkpoint_id: end.checkpoint_id,
        against: { kind: "checkpoint", checkpoint_id: start.checkpoint_id },
      });
      expect(paired.files.length).toBe(diff.files.length);
      await failure(
        () => api.checkpoint.diff({ workspace_id, checkpoint_id: "ckp_khong_co" }),
        "not_found",
      );
      await failure(() => api.checkpoint.list({ workspace_id: "ws_khong_co" }), "not_found");

      const before = await api.file.read({ workspace_id, path: target.path });
      const tree = await api.file.list({ workspace_id, path: "", depth: 3 });
      const topic = `workspace:${workspace_id}` as const;
      const events = await watch<WorkspaceEvent>(
        api,
        topic,
        tree.watermark,
        async () => (await api.file.list({ workspace_id, path: "", depth: 1 })).watermark,
      );
      await api.file.write({
        workspace_id,
        path: target.path,
        expected_version: before.version,
        content: "nội dung khác\n",
      });

      const restored = await api.checkpoint.restore({
        workspace_id,
        checkpoint_id: end.checkpoint_id,
        scope: "files",
        files: [target.path],
      });
      expect(restored.rescue_checkpoint_id.length).toBeGreaterThan(0);
      expect(restored.cutoff_seq ?? null).toBeNull();
      await events.wait(
        (event) =>
          event.type === "files.changed" &&
          event.data.source === "revert" &&
          !event.data.external &&
          event.data.paths.includes(target.path),
        "files.changed revert",
      );
      const after = await api.file.read({ workspace_id, path: target.path });
      expect(after.content).not.toBe("nội dung khác\n");
      const listed = await api.checkpoint.list({ workspace_id });
      expect(listed.items).toHaveLength(list.items.length + 1);
      const rescue = listed.items.find(
        (item) => item.checkpoint_id === restored.rescue_checkpoint_id,
      );
      expect(rescue?.kind).toBe("rescue");

      const noSession = await failure(
        () =>
          api.checkpoint.restore({
            workspace_id,
            checkpoint_id: start.checkpoint_id,
            scope: "both",
          }),
        "invalid_params",
      );
      expect(noSession.details?.field).toBe("session_id");
      const badFiles = await failure(
        () =>
          api.checkpoint.restore({
            workspace_id,
            checkpoint_id: start.checkpoint_id,
            scope: "both",
            session_id: "ses_khong_co",
            files: [target.path],
          }),
        "invalid_params",
      );
      expect(badFiles.details?.field).toBe("files");
    },
  },
];
