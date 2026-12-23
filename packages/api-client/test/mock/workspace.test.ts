import { describe, expect, test } from "bun:test";

import type { Session, Workspace, WorkspacesEvent } from "../../src/generated/types";
import { RpcFailure, connect } from "./harness";

describe("workspaces", () => {
  test("the sample workspace counts its sessions and running workers", async () => {
    const host = await connect();
    const list = host.send("workspace.list", {});
    expect(list.items).toHaveLength(1);
    expect(list.items[0]).toMatchObject({
      workspace_id: "ws_mock",
      name: "Wind_Agent",
      storage_mode: "workspace",
      is_open: true,
      write_grant: "granted",
      session_count: 8,
      running_worker_count: 3,
    });
    expect(list.watermark.seq).toBeGreaterThanOrEqual(0);
  });

  test("a new or closed session republishes the workspace on topic workspaces", async () => {
    const host = await connect();
    const list = host.send("workspace.list", {});
    host.send("event.subscribe", {
      topics: [{ topic: "workspaces", since: list.watermark }],
    });
    const session = host.newSession("Thử đếm");
    const updated = () =>
      host.events
        .filter((event) => event.topic === "workspaces" && event.type === "workspace.updated")
        .map((event) => event.data as Workspace);
    expect(updated().at(-1)).toMatchObject({ workspace_id: "ws_mock", session_count: 9 });
    host.send("session.delete", { session_id: session });
    const after = host.send("workspace.list", {}).items[0];
    expect(after?.session_count).toBe(8);
    expect(updated().at(-1)?.session_count).toBe(8);
  });

  test("opening, storage, write grant and closing change the workspace and send events", async () => {
    const host = await connect();
    const before = host.send("workspace.list", {});
    host.send("event.subscribe", {
      topics: [{ topic: "workspaces", since: before.watermark }],
    });
    const opened = host.send("workspace.open", { path: "E:\\du-an\\Mau" });
    expect(opened).toMatchObject({
      name: "Mau",
      root: "E:/du-an/Mau",
      storage_mode: "app_data",
      is_open: true,
      session_count: 0,
      running_worker_count: 0,
    });
    const created = host.events.find(
      (event) => event.topic === "workspaces" && event.type === "workspace.created",
    );
    expect(created?.data).toMatchObject({ workspace_id: opened.workspace_id });
    // The same folder with another spelling is the same workspace.
    const again = host.send("workspace.open", { path: "e:/du-an/mau/" });
    expect(again.workspace_id).toBe(opened.workspace_id);
    expect(host.send("workspace.list", {}).items).toHaveLength(2);

    const stored = host.send("workspace.storage.set", {
      workspace_id: opened.workspace_id,
      mode: "workspace",
    });
    expect(stored.storage_mode).toBe("workspace");
    const revoked = host.send("workspace.write.revoke", { workspace_id: opened.workspace_id });
    expect(revoked.workspace.write_grant).toBe("revoked");
    expect(revoked.active_runs).toBe(0);
    const granted = host.send("workspace.write.grant", { workspace_id: opened.workspace_id });
    expect(granted.write_grant).toBe("granted");
    const closed = host.send("workspace.close", { workspace_id: opened.workspace_id });
    expect(closed.is_open).toBe(false);

    const updates = host.events
      .filter((event) => event.topic === "workspaces" && event.type === "workspace.updated")
      .map((event) => event.data as Workspace)
      .filter((workspace) => workspace.workspace_id === opened.workspace_id);
    expect(updates.map((workspace) => workspace.storage_mode).at(-1)).toBe("workspace");
    expect(updates.at(-1)?.is_open).toBe(false);
    expect(updates.at(-1)?.write_grant).toBe("granted");
  });

  test("a bad path or unknown workspace is refused", async () => {
    const host = await connect();
    for (const path of ["", "   ", "du-an/Mau"]) {
      try {
        host.send("workspace.open", { path });
        throw new Error("expected invalid_params");
      } catch (error) {
        expect(error).toBeInstanceOf(RpcFailure);
        expect((error as RpcFailure).data.code).toBe("invalid_params");
      }
    }
    try {
      host.send("workspace.close", { workspace_id: "ws_none" });
      throw new Error("expected not_found");
    } catch (error) {
      expect((error as RpcFailure).data.code).toBe("not_found");
    }
  });

  test("the workspaces topic replays from a watermark without gaps", async () => {
    const host = await connect();
    const before = host.send("workspace.list", {});
    host.send("workspace.close", { workspace_id: "ws_mock" });
    host.send("event.subscribe", {
      topics: [{ topic: "workspaces", since: before.watermark }],
    });
    const events = host.events.filter((event) => event.topic === "workspaces");
    expect(events).toHaveLength(1);
    expect(events[0]?.type).toBe("workspace.updated");
    const data = events[0]?.data as WorkspacesEvent;
    expect(data.type === "workspace.updated" && data.data.is_open).toBe(false);
    expect(host.send("session.list", { workspace_id: "ws_mock" }).items.every((s: Session) => s.workspace_id === "ws_mock")).toBe(true);
  });
});
