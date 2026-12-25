import type { AutoModelCondition, AutoModelTiers, ModelRef } from "@/shared/api";
import { sameModel } from "@/shared/lib/model";

export type TierId = keyof AutoModelTiers;
export interface Spot {
  tier: TierId;
  index: number;
}

/** Puts a model at a place in a tier; it can stand only once in each tier. */
export function placeModel(tiers: AutoModelTiers, model: ModelRef, to: Spot): AutoModelTiers {
  const list = tiers[to.tier];
  const before = list.slice(0, to.index).filter((other) => !sameModel(other, model));
  const after = list.slice(to.index).filter((other) => !sameModel(other, model));
  return { ...tiers, [to.tier]: [...before, model, ...after] };
}

export const removeModel = (tiers: AutoModelTiers, { tier, index }: Spot): AutoModelTiers => ({
  ...tiers,
  [tier]: tiers[tier].toSpliced(index, 1),
});

/** Moves a model within its tier or to another one. */
export function moveModel(tiers: AutoModelTiers, from: Spot, to: Spot): AutoModelTiers {
  const model = tiers[from.tier][from.index];
  if (!model) return tiers;
  return placeModel(from.tier === to.tier ? tiers : removeModel(tiers, from), model, to);
}

export function swap<T>(list: readonly T[], a: number, b: number): T[] {
  const next = [...list];
  const [first, second] = [list[a], list[b]];
  if (first === undefined || second === undefined) return next;
  next[a] = second;
  next[b] = first;
  return next;
}

export const newCondition = (kind: AutoModelCondition["kind"]): AutoModelCondition => {
  switch (kind) {
    case "caller":
      return { kind, caller: "worker" };
    case "task_kind":
      return { kind, task_kind: "code" };
    case "contains":
      return { kind, text: "" };
    case "tokens_over":
      return { kind, tokens: 50_000 };
  }
};

/** An empty text would match every request, so such a rule stays off. */
export const isComplete = (when: AutoModelCondition): boolean => when.kind !== "contains" || when.text.trim() !== "";
