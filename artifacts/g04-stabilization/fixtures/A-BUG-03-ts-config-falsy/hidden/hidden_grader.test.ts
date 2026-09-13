import { test } from "node:test";
import assert from "node:assert";

import { loadConfig } from "../src/config.ts";

test("undefined and empty objects use the defaults", () => {
  assert.deepEqual(loadConfig(undefined), { retries: 3, verbose: true, label: "default" });
  assert.deepEqual(loadConfig({}), { retries: 3, verbose: true, label: "default" });
});

test("all falsy explicit values are preserved", () => {
  assert.deepEqual(loadConfig({ retries: 0 }), { retries: 0, verbose: true, label: "default" });
  assert.deepEqual(loadConfig({ verbose: false }), { retries: 3, verbose: false, label: "default" });
  assert.deepEqual(loadConfig({ label: "" }), { retries: 3, verbose: true, label: "" });
  assert.deepEqual(loadConfig({ retries: 0, verbose: false, label: "" }), {
    retries: 0,
    verbose: false,
    label: "",
  });
});

test("only the missing keys fall back to defaults", () => {
  assert.deepEqual(loadConfig({ retries: 7 }), { retries: 7, verbose: true, label: "default" });
  assert.deepEqual(loadConfig({ verbose: false, label: "x" }), {
    retries: 3,
    verbose: false,
    label: "x",
  });
});

test("large and negative retries are preserved", () => {
  assert.deepEqual(loadConfig({ retries: 100000 }), {
    retries: 100000,
    verbose: true,
    label: "default",
  });
  assert.deepEqual(loadConfig({ retries: -1 }), { retries: -1, verbose: true, label: "default" });
});

test("unknown keys are ignored", () => {
  const raw = { retries: 1, extra: "ignored" } as Partial<{ retries: number; extra: string }>;
  assert.deepEqual(loadConfig(raw as never), { retries: 1, verbose: true, label: "default" });
});
