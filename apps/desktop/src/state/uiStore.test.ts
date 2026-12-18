import { beforeEach, expect, test } from "bun:test";
import {
  INFO_DEFAULT,
  INFO_MAX,
  INFO_MIN,
  SIDE_DEFAULT,
  SIDE_MAX,
  SIDE_MIN,
  defaultWorkspaceLayout,
  isSessionTabVisible,
  parseUiLayout,
  useUiStore,
  workspacesToRestore,
} from "./uiStore";

function reset(): void {
  useUiStore.setState({
    ...defaultWorkspaceLayout(),
    theme: "system",
    density: "compact",
    activeWorkspaceId: "ws-1",
    openWorkspaceIds: undefined,
    layouts: {},
    hydrated: true,
    reviewTarget: null,
    outputs: {},
  });
}

beforeEach(reset);

test("model and provider pages open independently and activate their own tabs", () => {
  const ui = useUiStore.getState();
  ui.openModelsTab();
  ui.openProvidersTab();
  ui.openProvidersTab();
  expect(useUiStore.getState().groups[0]?.tabs.map(t => t.id)).toEqual(["models", "providers"]);
  ui.activateTab(0, "models");
  expect(useUiStore.getState().activity).toBe("models");
});

test("fresh layouts use dark and proportional panes, saved preferences keep their sizes and theme", () => {
  const store = useUiStore.getState();
  store.hydrate(undefined);
  expect(useUiStore.getState().theme).toBe("dark");
  expect(useUiStore.getState().autoSize).toBe(true);
  store.hydrate(JSON.stringify({
    theme: "system", activeWorkspaceId: "ws-1",
    workspaces: { "ws-1": { sideSize: 260, infoSize: 340 } },
  }));
  const restored = useUiStore.getState();
  expect(restored.theme).toBe("system");
  expect(restored.autoSize).toBe(false);
  expect(restored.sideSize).toBe(260);
  expect(restored.infoSize).toBe(340);
});

test("switching compact panes keeps the other pane available at desktop width", () => {
  const store = useUiStore.getState();
  store.setInfoVisible(true);
  expect(useUiStore.getState().foregroundPane).toBe("info");
  expect(useUiStore.getState().sideVisible).toBe(true);
  store.showActivity("explorer");
  expect(useUiStore.getState().foregroundPane).toBe("side");
  expect(useUiStore.getState().infoVisible).toBe(true);
  expect(store.serialize()).not.toContain("foregroundPane");
});

test("open, focus and close centre tabs keep one tab per ref", () => {
  const store = useUiStore.getState();
  store.openSessionTab("ws-1", "s1");
  store.openSessionTab("ws-1", "s2");
  expect(useUiStore.getState().groups[0]?.tabs.map((tab) => tab.id)).toEqual([
    "session:s1",
    "session:s2",
  ]);
  expect(useUiStore.getState().groups[0]?.activeTabId).toBe("session:s2");

  store.openSessionTab("ws-1", "s1");
  expect(useUiStore.getState().groups[0]?.tabs.length).toBe(2);
  expect(useUiStore.getState().groups[0]?.activeTabId).toBe("session:s1");

  store.closeTab(0, "session:s1");
  expect(useUiStore.getState().groups[0]?.activeTabId).toBe("session:s2");
  store.closeTab(0, "session:s2");
  expect(useUiStore.getState().groups[0]?.tabs).toEqual([]);
  expect(useUiStore.getState().groups[0]?.activeTabId).toBeUndefined();
});

test("split right creates a second group and routes new tabs to it", () => {
  const store = useUiStore.getState();
  store.openSessionTab("ws-1", "s1");
  store.splitRight();
  expect(useUiStore.getState().groups.length).toBe(2);
  expect(useUiStore.getState().focusedGroup).toBe(1);

  store.openFileTab("ws-1", "src/main.ts");
  expect(useUiStore.getState().groups[1]?.tabs.map((tab) => tab.id)).toEqual([
    "file:src/main.ts",
  ]);

  // Focusing the first group's tab does not duplicate it.
  store.activateTab(0, "session:s1");
  expect(useUiStore.getState().focusedGroup).toBe(0);
  expect(useUiStore.getState().groups[1]?.tabs.length).toBe(1);
  store.splitRight();
  expect(useUiStore.getState().focusedGroup).toBe(1);
});

test("closing an empty split restores the full pane and persists that layout", () => {
  const store = useUiStore.getState();
  store.openModelsTab();
  store.splitRight();
  store.closeGroup(1);
  expect(useUiStore.getState().focusedGroup).toBe(0);
  const json = useUiStore.getState().serialize();
  reset();
  store.hydrate(json);
  expect(useUiStore.getState().groups).toHaveLength(1);
  expect(useUiStore.getState().groups[0]?.activeTabId).toBe("models");
  store.closeGroup(0);
  expect(useUiStore.getState().groups).toHaveLength(1);
});

test("closing either occupied pane keeps file and session tabs and activates the other pane", () => {
  const store = useUiStore.getState();
  store.openFileTab("ws-1", "draft.ts");
  store.splitRight();
  store.openSessionTab("ws-1", "s1");
  store.closeGroup(0);
  expect(useUiStore.getState().groups[0]?.activeTabId).toBe("session:s1");
  store.splitRight();
  store.openModelsTab();
  store.closeGroup(1);
  const [group] = useUiStore.getState().groups;
  expect(group?.tabs.map(t => t.id)).toEqual(["session:s1", "file:draft.ts", "models"]);
  expect(group?.activeTabId).toBe("session:s1");
});

test("serialize and hydrate round-trip layout, sizes, groups and theme", () => {
  const store = useUiStore.getState();
  store.setActivity("sessions");
  store.setSideSize(312);
  store.setInfoSize(421);
  store.setInfoTab("plan");
  store.setTheme("dark");
  store.setDensity("comfortable");
  store.openSessionTab("ws-1", "s1");
  store.openFileTab("ws-1", "src/app.ts");
  const json = useUiStore.getState().serialize();

  reset();
  useUiStore.getState().hydrate(json);
  const state = useUiStore.getState();
  expect(state.theme).toBe("dark");
  expect(state.density).toBe("comfortable");
  expect(state.activity).toBe("sessions");
  expect(state.sideSize).toBe(312);
  expect(state.infoSize).toBe(421);
  expect(state.autoSize).toBe(false);
  expect(state.infoTab).toBe("plan");
  expect(state.groups[0]?.tabs.map((tab) => tab.id)).toEqual([
    "session:s1",
    "file:src/app.ts",
  ]);
  expect(state.activeWorkspaceId).toBe("ws-1");
  expect(state.hydrated).toBe(true);
});

test("per-workspace layouts survive a workspace switch and a round trip", () => {
  const store = useUiStore.getState();
  store.openSessionTab("ws-1", "s1");
  store.setSideSize(300);
  store.switchWorkspace("ws-2");
  store.openSessionTab("ws-2", "s2");
  store.setSideSize(220);
  const json = useUiStore.getState().serialize();

  reset();
  useUiStore.getState().hydrate(json);
  expect(useUiStore.getState().activeWorkspaceId).toBe("ws-2");
  expect(useUiStore.getState().groups[0]?.tabs.map((tab) => tab.id)).toEqual(["session:s2"]);
  expect(useUiStore.getState().sideSize).toBe(220);
  useUiStore.getState().switchWorkspace("ws-1");
  expect(useUiStore.getState().sideSize).toBe(300);
  expect(useUiStore.getState().groups[0]?.tabs.map((tab) => tab.id)).toEqual(["session:s1"]);
});

test("invalid JSON falls back to defaults and sizes clamp", () => {
  useUiStore.getState().hydrate("{not json");
  let state = useUiStore.getState();
  expect(state.sideSize).toBe(SIDE_DEFAULT);
  expect(state.infoSize).toBe(INFO_DEFAULT);
  expect(state.groups.length).toBe(1);
  expect(state.groups[0]?.tabs).toEqual([]);

  state.setSideSize(1);
  expect(useUiStore.getState().sideSize).toBe(SIDE_MIN);
  state.setSideSize(9999);
  expect(useUiStore.getState().sideSize).toBe(SIDE_MAX);
  state.setInfoSize(1);
  expect(useUiStore.getState().infoSize).toBe(INFO_MIN);
  state.setInfoSize(9999);
  expect(useUiStore.getState().infoSize).toBe(INFO_MAX);
});

test("hydrate drops unknown tab kinds and extra groups and clamps persisted sizes", () => {
  useUiStore.getState().hydrate(
    JSON.stringify({
      version: 1,
      theme: "neon",
      density: "large",
      activeWorkspaceId: "ws-1",
      workspaces: {
        "ws-1": {
          activity: "sessions",
          sideSize: 9999,
          infoSize: 1,
          groups: [
            {
              tabs: [
                { id: "session:s1", kind: "session", ref: "s1" },
                { id: "bogus", kind: "bogus" },
              ],
              activeTabId: "bogus",
            },
            { tabs: [] },
            { tabs: [] },
          ],
          focusedGroup: 9,
        },
      },
    }),
  );
  const state = useUiStore.getState();
  expect(state.sideSize).toBe(SIDE_MAX);
  expect(state.infoSize).toBe(INFO_MIN);
  expect(state.groups.length).toBe(2);
  expect(state.groups[0]?.tabs.map((tab) => tab.id)).toEqual(["session:s1"]);
  expect(state.groups[0]?.activeTabId).toBe("session:s1");
  expect(state.focusedGroup).toBe(1);
  expect(state.theme).toBe("dark");
  expect(state.density).toBe("compact");
});

test("openReview focuses one review tab and keeps the latest target", () => {
  const store = useUiStore.getState();
  store.openReview({ changesetId: "cs-1", turnId: "turn-1" });
  let state = useUiStore.getState();
  expect(state.groups[0]?.tabs.map((tab) => tab.id)).toEqual(["review"]);
  expect(state.reviewTarget).toEqual({ changesetId: "cs-1", turnId: "turn-1" });
  expect(state.groups[0]?.tabs[0]?.ref).toBe("cs-1");

  useUiStore.getState().openReview({ changesetId: "cs-2" });
  state = useUiStore.getState();
  expect(state.groups[0]?.tabs.length).toBe(1);
  expect(state.groups[0]?.tabs[0]?.ref).toBe("cs-2");
  expect(state.reviewTarget).toEqual({ changesetId: "cs-2" });
});

test("openOutputTab adds a read-only output tab with in-memory content", () => {
  useUiStore.getState().openOutputTab("ws-1", "run_command", "line 1\nline 2");
  const state = useUiStore.getState();
  const tab = state.groups[0]?.tabs[0];
  expect(tab?.kind).toBe("output");
  expect(tab?.ref).toBe(tab?.id);
  expect(state.outputs[tab?.id ?? ""]?.content).toBe("line 1\nline 2");
  expect(state.groups[0]?.activeTabId).toBe(tab?.id);
});

test("a session tab is visible only while it is the active tab of a group", () => {
  const store = useUiStore.getState();
  expect(isSessionTabVisible(store.groups, "s1")).toBe(false);
  store.openSessionTab("ws-1", "s1");
  expect(isSessionTabVisible(useUiStore.getState().groups, "s1")).toBe(true);
  store.openSessionTab("ws-1", "s2");
  expect(isSessionTabVisible(useUiStore.getState().groups, "s1")).toBe(false);
  expect(isSessionTabVisible(useUiStore.getState().groups, "s2")).toBe(true);
});

test("openWorkspaceIds persists open workspaces, respects explicit empty close, and migrates legacy layout", () => {
  const store = useUiStore.getState();
  store.openModelsTab();
  store.openProvidersTab();
  store.setActivity("vm");
  store.setOpenWorkspaces(["ws-1", "ws-2"], "ws-1");
  const saved = useUiStore.getState().serialize();

  reset();
  useUiStore.getState().hydrate(saved);
  expect(useUiStore.getState().openWorkspaceIds).toEqual(["ws-1", "ws-2"]);
  expect(workspacesToRestore(parseUiLayout(saved))).toEqual(["ws-1", "ws-2"]);

  // Explicitly closing all workspaces keeps the saved per-workspace layout for later
  // while recording an empty open list so next launch stays on StartScreen.
  useUiStore.getState().setOpenWorkspaces([], undefined);
  const closedJson = useUiStore.getState().serialize();
  const parsedClosed = parseUiLayout(closedJson);
  expect(parsedClosed.openWorkspaceIds).toEqual([]);
  expect(parsedClosed.activeWorkspaceId).toBeUndefined();
  expect(workspacesToRestore(parsedClosed)).toEqual([]);
  expect(parsedClosed.workspaces["ws-1"]?.activity).toBe("vm");
  expect(parsedClosed.workspaces["ws-1"]?.groups[0]?.tabs.map((t) => t.id)).toEqual([
    "models",
    "providers",
  ]);

  // Legacy layouts without openWorkspaceIds fall back to activeWorkspaceId.
  const legacy = parseUiLayout(
    JSON.stringify({ version: 1, activeWorkspaceId: "ws-legacy", workspaces: {} }),
  );
  expect(workspacesToRestore(legacy)).toEqual(["ws-legacy"]);
});
