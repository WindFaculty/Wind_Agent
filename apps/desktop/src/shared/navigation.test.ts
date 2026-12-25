import { beforeEach, expect, test } from "bun:test";
import { useNavigation } from "./navigation";

beforeEach(() => useNavigation.setState({ workspaceId: "w", page: "agent", sessionId: undefined }));

test("a conversation just made fills the empty chat and leaves the page alone", () => {
  useNavigation.getState().go("manage");
  useNavigation.getState().adoptSession("w", "new");
  expect(useNavigation.getState()).toMatchObject({ page: "manage", sessionId: "new" });
});

test("it does not replace a conversation or project the user opened meanwhile", () => {
  useNavigation.getState().openSession("other");
  useNavigation.getState().adoptSession("w", "new");
  expect(useNavigation.getState().sessionId).toBe("other");

  useNavigation.setState({ workspaceId: "w2", sessionId: undefined });
  useNavigation.getState().adoptSession("w", "new");
  expect(useNavigation.getState().sessionId).toBeUndefined();
});

test("it is adopted while the first project shows because none was picked", () => {
  useNavigation.setState({ workspaceId: undefined });
  useNavigation.getState().adoptSession("w", "new");
  expect(useNavigation.getState().sessionId).toBe("new");
});
