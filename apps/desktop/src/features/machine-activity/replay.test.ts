import { expect, test } from "bun:test";
import type { VmActivity } from "@/shared/api";
import { frameAt } from "./useReplay";

const entry = (activity_id: string, frame?: string) => ({ activity_id, ...(frame && { frame }) }) as VmActivity;
const list = [entry("a"), entry("b", "1"), entry("c"), entry("d", "2")];

test("a command shows the screen as it was before it", () => {
  expect(frameAt(list, 0, false)).toBeUndefined();
  expect(frameAt(list, 2, false)?.frame).toBe("1");
  expect(frameAt(list, 3, false)?.frame).toBe("2");
});

test("where each session has its own screen, a picture of another session is not shown", () => {
  const by = (session_id: string, frame?: string) => ({ ...entry(`${session_id}${frame}`, frame), session_id });
  const shared = [by("a", "1"), by("b"), by("b", "2"), by("a")];
  expect(frameAt(shared, 1, true)).toBeUndefined();
  expect(frameAt(shared, 3, true)?.frame).toBe("1");
  expect(frameAt(shared, 3, false)?.frame).toBe("2");
});
