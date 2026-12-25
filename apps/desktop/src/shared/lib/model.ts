import type { ModelRef } from "@/shared/api";

/** Leaves the choice to the gateway. */
export const AUTO: ModelRef = { provider_id: "auto", model_id: "auto" };
export const modelKey = (model: ModelRef): string => `${model.provider_id}/${model.model_id}`;
export const sameModel = (a: ModelRef, b: ModelRef): boolean => modelKey(a) === modelKey(b);
