import { expect, test } from "bun:test";
import type { Notification } from "@/shared/api";
import { applyNotificationEvent } from "./model";

const note = (id: string, read = false): Notification => ({
  notification_id: id,
  read,
  resolved: false,
  created_ms: 0,
  level: "info",
  title: id,
});

test("new notifications come first and updates keep their place", () => {
  const list = [note("b"), note("a")];
  expect(applyNotificationEvent(list, { type: "notification.added", data: note("c") }).map((n) => n.title)).toEqual(["c", "b", "a"]);
  expect(applyNotificationEvent(list, { type: "notification.updated", data: note("a", true) })[1]?.read).toBe(true);
});

test("an update of an unloaded notification changes nothing", () => {
  const list = [note("a")];
  expect(applyNotificationEvent(list, { type: "notification.updated", data: note("old") })).toBe(list);
});
