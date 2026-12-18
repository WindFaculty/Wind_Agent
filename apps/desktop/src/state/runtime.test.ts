import { expect, test } from "bun:test";
import type { WorkspaceSummary } from "../generated/protocol";
import type { Method, MethodTypes } from "../ipc/client";
import type { HostClient } from "../ipc/host";
import { openWorkspaceWith, restoreOpenWorkspaces } from "./runtime";
import { defaultWorkspaceLayout, useUiStore } from "./uiStore";
import { useWorkspaceStore } from "./workspaceStore";

test("openWorkspaceWith resolves before a slow session/list completes and hydrates sessions later", async () => {
  useWorkspaceStore.setState({
    workspaces: {},
    order: [],
    recent: [],
    activeWorkspaceId: undefined,
    activeSessionByWorkspace: {},
  });

  let releaseSessions!: () => void;
  const sessionsGate = new Promise<void>((resolve) => {
    releaseSessions = resolve;
  });

  const fakeHost: HostClient = {
    mode: "mock",
    async call<M extends Method>(method: M, _params: MethodTypes[M]["params"]): Promise<MethodTypes[M]["result"]> {
      if (method === "workspace/open") {
        return {
          workspace_id: "ws-slow",
          root: "D:\\demo",
          name: "demo",
          storage_mode: "app_data",
        } as MethodTypes[M]["result"];
      }
      if (method === "fs/tree") {
        return { entries: [], next_cursor: undefined } as MethodTypes[M]["result"];
      }
      if (method === "session/list") {
        await sessionsGate;
        return {
          sessions: [
            {
              session_id: "sess-1",
              workspace_id: "ws-slow",
              title: "Restored session",
              updated_ms: 1_700_000_000_000,
            },
          ],
          next_cursor: undefined,
        } as MethodTypes[M]["result"];
      }
      if (method === "changeset/list") {
        return { changesets: [] } as MethodTypes[M]["result"];
      }
      throw new Error(`unexpected method: ${String(method)}`);
    },
    subscribe() {
      return () => {};
    },
    async pickFolder() {
      return null;
    },
  };

  const workspaceId = await openWorkspaceWith(fakeHost, "D:\\demo");
  expect(workspaceId).toBe("ws-slow");

  const immediate = useWorkspaceStore.getState().workspaces["ws-slow"];
  expect(immediate?.sessionsLoading).toBe(true);
  expect(immediate?.sessions).toEqual([]);

  releaseSessions();
  await new Promise((resolve) => setTimeout(resolve, 10));

  const hydrated = useWorkspaceStore.getState().workspaces["ws-slow"];
  expect(hydrated?.sessionsLoading).toBe(false);
  expect(hydrated?.sessions.map((s) => s.session_id)).toEqual(["sess-1"]);
});

test("restoreOpenWorkspaces reopens saved workspaces, skips missing folders, and preserves layout", async () => {
  useWorkspaceStore.setState({
    workspaces: {},
    order: [],
    recent: [],
    activeWorkspaceId: undefined,
    activeSessionByWorkspace: {},
  });
  useUiStore.setState({
    ...defaultWorkspaceLayout(),
    activeWorkspaceId: undefined,
    openWorkspaceIds: undefined,
    layouts: {},
    hydrated: false,
    reviewTarget: null,
    outputs: {},
  });

  const recent: WorkspaceSummary[] = [
    {
      workspace_id: "ws-a",
      root: "D:\\proj-a",
      name: "proj-a",
      storage_mode: "app_data",
      is_open: false,
    },
    {
      workspace_id: "ws-missing",
      root: "D:\\deleted",
      name: "deleted",
      storage_mode: "app_data",
      is_open: false,
    },
    {
      workspace_id: "ws-b",
      root: "D:\\proj-b",
      name: "proj-b",
      storage_mode: "app_data",
      is_open: false,
    },
  ];
  const openedPaths: string[] = [];
  const fakeHost: HostClient = {
    mode: "mock",
    async call<M extends Method>(method: M, params: MethodTypes[M]["params"]): Promise<MethodTypes[M]["result"]> {
      if (method === "workspace/open") {
        const path = (params as { path: string }).path;
        openedPaths.push(path);
        if (path === "D:\\deleted") throw new Error("folder removed");
        const entry = recent.find((item) => item.root === path)!;
        return {
          workspace_id: entry.workspace_id,
          root: entry.root,
          name: entry.name,
          storage_mode: entry.storage_mode,
        } as MethodTypes[M]["result"];
      }
      if (method === "fs/tree") {
        return { entries: [], next_cursor: undefined } as MethodTypes[M]["result"];
      }
      if (method === "session/list") {
        return { sessions: [], next_cursor: undefined } as MethodTypes[M]["result"];
      }
      if (method === "changeset/list") {
        return { changesets: [] } as MethodTypes[M]["result"];
      }
      throw new Error(`unexpected method: ${String(method)}`);
    },
    subscribe() {
      return () => {};
    },
    async pickFolder() {
      return null;
    },
  };

  const savedLayout = JSON.stringify({
    version: 1,
    theme: "dark",
    density: "compact",
    activeWorkspaceId: "ws-a",
    openWorkspaceIds: ["ws-a", "ws-missing", "ws-b"],
    workspaces: {
      "ws-a": {
        activity: "vm",
        sideVisible: true,
        sideSize: 280,
        infoVisible: false,
        infoSize: 340,
        groups: [
          {
            tabs: [{ id: "models", kind: "models" }, { id: "providers", kind: "providers" }],
            activeTabId: "providers",
          },
        ],
        focusedGroup: 0,
      },
    },
  });

  const restored = await restoreOpenWorkspaces(fakeHost, recent, savedLayout);
  expect(openedPaths).toEqual(["D:\\proj-a", "D:\\deleted", "D:\\proj-b"]);
  expect(restored).toEqual(["ws-a", "ws-b"]);
  expect(useWorkspaceStore.getState().order).toEqual(["ws-a", "ws-b"]);
  expect(useWorkspaceStore.getState().activeWorkspaceId).toBe("ws-a");

  const ui = useUiStore.getState();
  expect(ui.hydrated).toBe(true);
  expect(ui.activeWorkspaceId).toBe("ws-a");
  expect(ui.openWorkspaceIds).toEqual(["ws-a", "ws-b"]);
  expect(ui.activity).toBe("vm");
  expect(ui.groups[0]?.tabs.map((t) => t.id)).toEqual(["models", "providers"]);
  expect(ui.groups[0]?.activeTabId).toBe("providers");
});

test("restoreOpenWorkspaces stays on StartScreen when openWorkspaceIds is explicitly empty", async () => {
  useWorkspaceStore.setState({
    workspaces: {},
    order: [],
    recent: [],
    activeWorkspaceId: undefined,
    activeSessionByWorkspace: {},
  });
  useUiStore.setState({
    ...defaultWorkspaceLayout(),
    activeWorkspaceId: undefined,
    openWorkspaceIds: undefined,
    layouts: {},
    hydrated: false,
    reviewTarget: null,
    outputs: {},
  });

  const recent: WorkspaceSummary[] = [
    {
      workspace_id: "ws-a",
      root: "D:\\proj-a",
      name: "proj-a",
      storage_mode: "app_data",
      is_open: false,
    },
  ];
  const fakeHost: HostClient = {
    mode: "mock",
    async call<M extends Method>(method: M): Promise<MethodTypes[M]["result"]> {
      throw new Error(`should not open workspace: ${String(method)}`);
    },
    subscribe() {
      return () => {};
    },
    async pickFolder() {
      return null;
    },
  };

  const restored = await restoreOpenWorkspaces(
    fakeHost,
    recent,
    JSON.stringify({ version: 1, openWorkspaceIds: [], workspaces: {} }),
  );
  expect(restored).toEqual([]);
  expect(useWorkspaceStore.getState().order).toEqual([]);
});
