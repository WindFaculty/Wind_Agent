import { expect, test } from "bun:test";
import { readFrameMessage } from "./frame";

test("reads what the preview script sends", () => {
  expect(readFrameMessage({ type: "windagent.ready", path: "a.html" })).toEqual({ type: "ready", path: "a.html" });
  expect(
    readFrameMessage({ type: "windagent.selection", quote: { exact: "x", selector: "h1" }, rect: { x: 1, y: 2, width: 3, height: 4 } }),
  ).toEqual({
    type: "selection",
    passage: { quote: { exact: "x", selector: "h1" }, rect: { x: 1, y: 2, width: 3, height: 4 } },
  });
  expect(readFrameMessage({ type: "windagent.selection" })).toEqual({ type: "selection", passage: undefined });
});

test("a page cannot send other shapes or endless text", () => {
  for (const bad of [null, 1, "x", {}, { type: "other" }, { type: "windagent.highlight.click", id: {} }])
    expect(readFrameMessage(bad)).toBeUndefined();
  const long = readFrameMessage({
    type: "windagent.selection",
    quote: { exact: "x".repeat(9999) },
    rect: { x: Number.NaN, y: "1", width: Infinity, height: 1 },
  });
  expect(long).toMatchObject({ passage: { rect: { x: 0, y: 0, width: 0, height: 1 } } });
  expect(long?.type === "selection" && long.passage?.quote.exact.length).toBe(2000);
});
