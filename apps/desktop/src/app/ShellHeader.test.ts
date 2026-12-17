import { expect, test } from "bun:test";
import type { ModelCatalogEntry } from "../generated/protocol";
import { catalogStatus } from "./ShellHeader";

const model: ModelCatalogEntry = {
  provider_id: "example",
  model_id: "test",
  display_name: "Test",
  protocol: "openai_chat",
  supports_tools: true,
  supports_reasoning: false,
  has_key: true,
};

test("header separates configuration from provider health and mock mode", () => {
  expect(catalogStatus([], false, false)).toBe("loading");
  expect(catalogStatus([], true, false)).toBe("setup");
  expect(catalogStatus([{ ...model, has_key: false }], true, false)).toBe("setup");
  expect(catalogStatus([model], true, false)).toBe("configured");
  expect(catalogStatus([{ ...model, has_key: false, local: true }], true, false)).toBe("configured");
  expect(catalogStatus([{ ...model, health: { state: "open" } }], true, false)).toBe("paused");
  const ready: ModelCatalogEntry = { ...model, health: { state: "healthy" } };
  expect(catalogStatus([model, ready], true, false)).toBe("ready");
  expect(catalogStatus([ready], true, true)).toBe("mock");
});
