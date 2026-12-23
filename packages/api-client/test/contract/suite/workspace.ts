/** Shared contract scenarios for `workspace.*` and the topic `workspaces`. */
import { expect } from "bun:test";

import type { WorkspacesEvent } from "../../../src";
import { failure, newSession, type Scenario, watch } from "../suite";

export const workspaceScenarios: Scenario[] = [
  {
    name: "workspace: mở, lưu trữ, quyền ghi, đóng và đếm phiên",
    needs: [
      "workspace.list",
      "workspace.open",
      "workspace.close",
      "workspace.storage.set",
      "workspace.write.grant",
      "workspace.write.revoke",
      "session.create",
      "session.delete",
    ],
    async run(context) {
      const { api, host } = context;
      const before = await api.workspace.list({});
      let main = before.items.find((item) => item.workspace_id === host.workspaceId);
      if (main === undefined) throw new Error("workspace của host không có trong danh sách");
      expect(main.session_count).toBeGreaterThanOrEqual(0);
      if (!main.is_open) {
        // A host starts with its workspaces closed until one is opened again.
        const reopened = await api.workspace.open({ path: main.root });
        expect(reopened.workspace_id).toBe(host.workspaceId);
        expect(reopened.is_open).toBe(true);
        main = reopened;
      }

      const events = await watch<WorkspacesEvent>(
        api,
        "workspaces",
        (await api.workspace.list({})).watermark,
        async () => (await api.workspace.list({})).watermark,
      );

      // A new session raises the count and deleting it lowers it again.
      const count = main.session_count;
      const sessionId = await newSession(context);
      const raised = await events.wait(
        (event) =>
          event.type === "workspace.updated" &&
          event.data.workspace_id === host.workspaceId &&
          event.data.session_count === count + 1,
        "workspace.updated khi thêm phiên",
      );
      if (raised.type !== "workspace.updated") throw new Error("loại sự kiện sai");
      expect(raised.data.is_open).toBe(true);
      await api.session.delete({ session_id: sessionId });
      await events.wait(
        (event) =>
          event.type === "workspace.updated" &&
          event.data.workspace_id === host.workspaceId &&
          event.data.session_count === count,
        "workspace.updated khi xóa phiên",
      );

      // Open a folder beside the main workspace: its parent folder exists.
      const root = main.root.replace(/[\\/]+$/, "");
      const cut = Math.max(root.lastIndexOf("/"), root.lastIndexOf("\\"));
      const parent = cut > 0 ? root.slice(0, cut) : root;
      const opened = await api.workspace.open({ path: parent });
      expect(opened.workspace_id).not.toBe(host.workspaceId);
      expect(opened.is_open).toBe(true);
      expect(opened.storage_mode).toBe("app_data");
      expect(opened.write_grant).toBe("granted");
      expect(opened.session_count).toBe(0);
      expect(opened.running_worker_count).toBe(0);
      expect(opened.name.length).toBeGreaterThan(0);
      await events.wait(
        (event) =>
          event.type === "workspace.created" && event.data.workspace_id === opened.workspace_id,
        "workspace.created",
      );

      const stored = await api.workspace.storage.set({
        workspace_id: opened.workspace_id,
        mode: "workspace",
      });
      expect(stored.storage_mode).toBe("workspace");
      await events.wait(
        (event) =>
          event.type === "workspace.updated" &&
          event.data.workspace_id === opened.workspace_id &&
          event.data.storage_mode === "workspace",
        "workspace.updated storage",
      );

      const revoked = await api.workspace.write.revoke({ workspace_id: opened.workspace_id });
      expect(revoked.workspace.write_grant).toBe("revoked");
      expect(revoked.active_runs).toBe(0);
      await events.wait(
        (event) =>
          event.type === "workspace.updated" &&
          event.data.workspace_id === opened.workspace_id &&
          event.data.write_grant === "revoked",
        "workspace.updated revoke",
      );

      const granted = await api.workspace.write.grant({ workspace_id: opened.workspace_id });
      expect(granted.write_grant).toBe("granted");
      await events.wait(
        (event) =>
          event.type === "workspace.updated" &&
          event.data.workspace_id === opened.workspace_id &&
          event.data.write_grant === "granted",
        "workspace.updated grant",
      );

      const closed = await api.workspace.close({ workspace_id: opened.workspace_id });
      expect(closed.is_open).toBe(false);
      expect(closed.storage_mode).toBe("workspace");
      await events.wait(
        (event) =>
          event.type === "workspace.updated" &&
          event.data.workspace_id === opened.workspace_id &&
          event.data.is_open === false,
        "workspace.updated close",
      );
      const again = await failure(
        () => api.workspace.close({ workspace_id: opened.workspace_id }),
        "not_found",
      );
      expect(again.code).toBe("not_found");
      await failure(() => api.workspace.close({ workspace_id: "ws_khong_co" }), "not_found");

      for (const path of ["", "   ", "relative/folder"]) {
        const error = await failure(() => api.workspace.open({ path }), "invalid_params");
        expect(error.details?.field).toBe("path");
      }
      const listed = await api.workspace.list({});
      const byId = (id: string) => listed.items.find((item) => item.workspace_id === id);
      expect(byId(host.workspaceId)?.is_open).toBe(true);
      expect(byId(opened.workspace_id)?.is_open).toBe(false);
      expect(byId(opened.workspace_id)?.storage_mode).toBe("workspace");
      expect(byId(opened.workspace_id)?.write_grant).toBe("granted");
    },
  },
];
