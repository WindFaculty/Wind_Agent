import { expect, test } from "bun:test";
import { closed, fileDoc, opened } from "./index";

const [a, b, c] = ["a", "b", "c"].map((path) => fileDoc("w", path)) as [ReturnType<typeof fileDoc>, ReturnType<typeof fileDoc>, ReturnType<typeof fileDoc>];
const three = [a, b, c].reduce(opened, { docs: [], current: undefined });

test("opening a file twice keeps one tab", () => {
  expect(opened(three, a)).toEqual({ docs: [a, b, c], current: a.id });
});

test("closing the tab on screen shows its neighbour", () => {
  expect(closed(three, c.id).current).toBe(b.id);
  expect(closed({ ...three, current: a.id }, a.id).current).toBe(b.id);
  expect(closed(three, a.id).current).toBe(c.id);
  expect(closed(opened({ docs: [], current: undefined }, a), a.id)).toEqual({ docs: [], current: undefined });
});
