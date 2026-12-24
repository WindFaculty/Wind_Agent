import { expect, test } from "bun:test";
import type { AutoModelTiers, ModelRef } from "@/shared/api";
import { isComplete, moveModel, newCondition, placeModel, removeModel, swap } from "./edit";

const ref = (id: string): ModelRef => ({ provider_id: "p", model_id: id });
const tiers: AutoModelTiers = { light: ["a", "b", "c"].map(ref), standard: ["d", "a"].map(ref), strong: [], fallback: [] };
const ids = (list: ModelRef[]) => list.map((model) => model.model_id).join("");

test("moving within a tier drops the model before the one it was dropped on", () => {
  expect(ids(moveModel(tiers, { tier: "light", index: 2 }, { tier: "light", index: 0 }).light)).toBe("cab");
  expect(ids(moveModel(tiers, { tier: "light", index: 0 }, { tier: "light", index: 2 }).light)).toBe("bac");
  expect(ids(moveModel(tiers, { tier: "light", index: 0 }, { tier: "light", index: 3 }).light)).toBe("bca");
});

test("moving to another tier takes it out of the first and never doubles it", () => {
  const next = moveModel(tiers, { tier: "light", index: 0 }, { tier: "standard", index: 0 });
  expect([ids(next.light), ids(next.standard)]).toEqual(["bc", "ad"]);
});

test("one step up, removing, and swapping rules", () => {
  expect(ids(placeModel(tiers, ref("c"), { tier: "light", index: 1 }).light)).toBe("acb");
  expect(ids(removeModel(tiers, { tier: "light", index: 1 }).light)).toBe("ac");
  expect(swap([1, 2, 3], 2, 1)).toEqual([1, 3, 2]);
  expect(swap([1, 2], 0, -1)).toEqual([1, 2]);
});

test("a rule on an empty text is not complete", () => {
  expect(isComplete(newCondition("contains"))).toBe(false);
  expect(isComplete({ kind: "contains", text: "bảo mật" })).toBe(true);
  expect(isComplete(newCondition("tokens_over"))).toBe(true);
});
