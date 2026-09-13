import { test } from "node:test";
import assert from "node:assert";

import { loadConfig } from "../src/config.ts";

test("defaults when raw is undefined", () => {
  assert.deepEqual(loadConfig(undefined), { retries: 3, verbose: true, label: "default" });
});

test("explicit zero retries is preserved", () => {
  assert.deepEqual(loadConfig({ retries: 0 }), { retries: 0, verbose: true, label: "default" });
});

test("explicit false verbose is preserved", () => {
  assert.deepEqual(loadConfig({ verbose: false }), { retries: 3, verbose: false, label: "default" });
});

test("explicit empty label is preserved", () => {
  assert.deepEqual(loadConfig({ label: "" }), { retries: 3, verbose: true, label: "" });
});
