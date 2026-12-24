import { expect, test } from "bun:test";
import { windowName } from "./AccountLimits";

test("a limit window is named by its length", () => {
  expect([300, 10_080, 1440, 90, undefined].map(windowName)).toEqual(["5 giờ", "7 ngày", "1 ngày", "1 giờ 30 phút", ""]);
});
