import { expect, test } from "bun:test";
import { useWorkspaceStore, type WorkspaceEntry } from "./workspaceStore";

function entry(): WorkspaceEntry {
  return {
    workspaceId: "ws-1",
    name: "demo",
    root: "C:\\demo",
    storageMode: "app_data",
    locked: false,
    tree: {},
    treeLoading: {},
    treeError: {},
    expanded: { "": true },
    sessions: [],
    sessionsLoading: false,
    nextSeq: 1,
    revision: 0,
  };
}

test("lock changes follow per-workspace seq and drive the editor lock state", () => {
  useWorkspaceStore.setState({
    workspaces: { "ws-1": entry() },
    order: ["ws-1"],
    recent: [],
    activeWorkspaceId: "ws-1",
    activeSessionByWorkspace: {},
    externalToken: 0,
    lastExternal: undefined,
  });

  useWorkspaceStore
    .getState()
    .applyUpdate("ws-1", 1, { type: "lock_changed", locked: true, by_turn_id: "turn-1" });
  expect(useWorkspaceStore.getState().workspaces["ws-1"]?.locked).toBe(true);
  expect(useWorkspaceStore.getState().workspaces["ws-1"]?.lockTurnId).toBe("turn-1");

  // Duplicate seq is ignored.
  useWorkspaceStore.getState().applyUpdate("ws-1", 1, { type: "lock_changed", locked: false });
  expect(useWorkspaceStore.getState().workspaces["ws-1"]?.locked).toBe(true);

  useWorkspaceStore
    .getState()
    .applyUpdate("ws-1", 2, { type: "external_change_detected", paths: ["src/main.ts"] });
  expect(useWorkspaceStore.getState().lastExternal?.paths).toEqual(["src/main.ts"]);
  expect(useWorkspaceStore.getState().workspaces["ws-1"]?.revision).toBe(2);
});
