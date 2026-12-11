import { expect, test } from "bun:test";
import type { Method, MethodTypes } from "../ipc/client";
import type { HostClient } from "../ipc/host";
import { openWorkspaceWith } from "./runtime";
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
