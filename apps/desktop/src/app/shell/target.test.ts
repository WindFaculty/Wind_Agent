import { beforeEach, expect, test } from "bun:test";
import type { Client, Notification } from "@/shared/api";
import { useNavigation } from "@/shared/navigation";
import { openNotification } from "./target";

let marked: (string[] | undefined)[] = [];
const client = {
  notification: {
    read: async ({ notification_ids }: { notification_ids?: string[] }) => void marked.push(notification_ids),
  },
} as unknown as Client;

const open = (entry: Partial<Notification>) =>
  openNotification(client, {
    notification_id: "n1",
    title: "Cần bạn",
    level: "info",
    created_ms: 0,
    read: false,
    resolved: false,
    ...entry,
  });

const where = () => {
  const { page, workspaceId, sessionId } = useNavigation.getState();
  return { page, workspaceId, sessionId };
};

beforeEach(() => {
  marked = [];
  useNavigation.setState({ page: "gateway", workspaceId: "a", sessionId: "cũ" });
});

test("a notification of another project opens its conversation in that project", () => {
  open({ workspace_id: "b", target: { type: "session", session_id: "s1" } });
  expect(where()).toEqual({ page: "agent", workspaceId: "b", sessionId: "s1" });
  expect(marked).toEqual([["n1"]]);
});

test("a notification of the project on screen keeps the open conversation", () => {
  open({ workspace_id: "a", target: { type: "worker", worker_id: "w1", orchestration_run_id: "r1" } });
  expect(where()).toEqual({ page: "manage", workspaceId: "a", sessionId: "cũ" });
});

test("a notification about no place is only marked read", () => {
  open({ workspace_id: "b" });
  expect(where()).toEqual({ page: "gateway", workspaceId: "a", sessionId: "cũ" });
  expect(marked).toHaveLength(1);
});

test("a notification that was read is not marked again", () => {
  open({ read: true, target: { type: "provider", provider_id: "p" } });
  expect(where().page).toBe("gateway");
  expect(marked).toEqual([]);
});
