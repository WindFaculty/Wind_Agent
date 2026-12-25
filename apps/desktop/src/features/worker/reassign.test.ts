import { expect, test } from "bun:test";
import type { ModelRef, OrchestrationWorker, VmStatus } from "@/shared/api";
import { changeOf, keysOf, placesFor, withRunner } from "./reassign-choices";

const auto: ModelRef = { provider_id: "auto", model_id: "auto" };
const models = new Map([["auto/auto", auto]]);
const worker = {
  runner: "codex",
  place: { type: "vm", vm_id: "vm_1" },
  model_ref: { provider_id: "p", model_id: "m" },
} as OrchestrationWorker;

test("nothing to send until something differs", () => {
  expect(changeOf(worker, keysOf(worker), models)).toBeUndefined();
});

test("sends only what the user changed", () => {
  const now = keysOf(worker);
  expect(changeOf(worker, { ...now, place: "host" }, models)).toEqual({ place: { type: "host" } });
  expect(changeOf(worker, { ...now, place: "vm_2", model: "auto/auto" }, models)).toEqual({
    place: { type: "vm", vm_id: "vm_2" },
    model_ref: auto,
  });
});

test("only Wind Agent's own runner is offered the shared machine", () => {
  const machines = [{ vm_id: "vm_1" }, { vm_id: "default", name: "Máy ảo dùng chung" }] as VmStatus[];
  expect(placesFor("internal", machines)).toEqual([
    ["host", "Máy của bạn"],
    ["default", "Máy ảo dùng chung"],
  ]);
  expect(placesFor("codex", machines)).toEqual([["host", "Máy của bạn"]]);
  expect(withRunner({ place: "default", runner: "internal", model: "" }, "codex").place).toBe("host");
});
