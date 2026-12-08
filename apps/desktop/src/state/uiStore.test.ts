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
  useUiStore,
} from "./uiStore";

function reset(): void {
  useUiStore.setState({
    ...defaultWorkspaceLayout(),
    theme: "system",
    density: "compact",
    activeWorkspaceId: "ws-1",
    layouts: {},
    hydrated: true,
    reviewTarget: null,
    outputs: {},
  });
}

beforeEach(reset);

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
  expect(state.theme).toBe("system");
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
