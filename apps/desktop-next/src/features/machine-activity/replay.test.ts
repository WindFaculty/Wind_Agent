import { expect, test } from "bun:test";
import type { VmActivity } from "@/shared/api";
import { frameAt } from "./useReplay";

const entry = (activity_id: string, frame?: string) => ({ activity_id, ...(frame && { frame }) }) as VmActivity;
const list = [entry("a"), entry("b", "1"), entry("c"), entry("d", "2")];

test("a command shows the screen as it was before it", () => {
  expect(frameAt(list, 0)).toBeUndefined();
  expect(frameAt(list, 2)?.frame).toBe("1");
  expect(frameAt(list, 3)?.frame).toBe("2");
});
