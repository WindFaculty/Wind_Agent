import { afterEach, expect, test } from "bun:test";
import { groupReviewSummaries } from "../features/review/reviewGroups";
import { createMockHost } from "../ipc/mock";
import { FIXTURE_ROOT } from "../ipc/mock/fixtures";
import { selectReviewSummaries, useReviewStore } from "./reviewStore";
import { useUiStore } from "./uiStore";
import { useWorkspaceStore } from "./workspaceStore";

const originalReview = useReviewStore.getState();
const originalUi = useUiStore.getState();
const originalWorkspace = useWorkspaceStore.getState();
afterEach(() => {
  useReviewStore.setState(originalReview, true);
  useUiStore.setState(originalUi, true);
  useWorkspaceStore.setState(originalWorkspace, true);
});

test("a failed first review request keeps the same empty snapshot", async () => {
  const id = "failed-restore";
  const read = () => selectReviewSummaries(useReviewStore.getState(), id);
  const before = read();
  expect(before).toEqual([]);
  expect(read()).toBe(before);
  await useReviewStore.getState().refresh({
    ...createMockHost(),
    async call() { throw new Error("offline"); },
  }, id);
  expect(useReviewStore.getState().error[id]).toBe("offline");
  expect(read()).toBe(before);
});

for (const activity of ["sessions", "review"] as const) {
  test(`restored ${activity} has a stable review snapshot until changeset/list resolves`, async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const id = workspace.workspace_id;
    useWorkspaceStore.getState().upsert({ ...workspace, is_open: true });
    useUiStore.getState().hydrate(JSON.stringify({
      activeWorkspaceId: id, theme: "system", workspaces: {
        [id]: { activity, sideVisible: true, sideSize: 304, infoSize: 418, groups: [{ tabs: [] }] },
      },
    }));
    useReviewStore.setState({ summaries: {} });
    expect(useUiStore.getState().activity).toBe(activity);
    expect(useUiStore.getState().activeWorkspaceId).toBe(id);
    const read = () => selectReviewSummaries(useReviewStore.getState(), id);
    const empty = read();
    const pending = useReviewStore.getState().refresh(host, id);
    expect(useReviewStore.getState().loading[id]).toBe(true);
    expect(read()).toBe(empty);
    const groups = () => groupReviewSummaries(read(), useWorkspaceStore.getState().workspaces[id]!.sessions, {});
    expect(groups()).toEqual([]);
    await pending;
    expect(read().length).toBeGreaterThan(0);
    expect(useReviewStore.getState().summaries[id]).toBe(read());
    expect(groups().length).toBeGreaterThan(0);
  });
}
