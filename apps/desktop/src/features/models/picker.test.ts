import { expect, test } from "bun:test";
import type { ModelCatalogEntry } from "../../generated/protocol";
import { AUTO_MODEL, modelOptionValue } from "../chat/turnFormat";
import {
  formatRetryClock,
  healthDotClass,
  pausedReason,
  pickerEntry,
  pickerGroups,
} from "./picker";

function model(overrides: Partial<ModelCatalogEntry>): ModelCatalogEntry {
  return {
    provider_id: "openrouter",
    model_id: "m",
    display_name: "M",
    protocol: "openai_chat",
    supports_tools: true,
    supports_reasoning: false,
    has_key: true,
    ...overrides,
  };
}

test("picker starts with Tự động then groups models by provider", () => {
  const groups = pickerGroups([
    model({ model_id: "free", display_name: "Free", free: true }),
    model({ provider_id: "ollama", model_id: "local", display_name: "Local", local: true }),
  ]);
  expect(groups[0]?.entries[0]?.label).toBe("Tự động");
  expect(groups[0]?.entries[0]?.value).toBe(modelOptionValue(AUTO_MODEL));
  expect(groups.map((group) => group.label)).toEqual(["", "openrouter", "ollama"]);
  expect(groups[1]?.entries[0]?.tags).toEqual(["Miễn phí"]);
  expect(groups[2]?.entries[0]?.tags).toEqual(["Cục bộ"]);
  expect(groups[1]?.entries[0]?.disabled).toBe(false);
});

test("open models stay visible but disabled with a cooldown tooltip", () => {
  const retryAt = new Date(2026, 0, 8, 13, 5).getTime();
  const open = model({
    model_id: "open",
    display_name: "Open",
    health: { state: "open", retry_at_ms: retryAt },
  });
  const degraded = model({ model_id: "slow", health: { state: "degraded" } });
  const groups = pickerGroups([open, degraded]);
  const [openEntry, degradedEntry] = groups[1]?.entries ?? [];
  expect(openEntry?.disabled).toBe(true);
  expect(openEntry?.disabledReason).toBe("Tạm ngắt đến 13:05");
  expect(degradedEntry?.disabled).toBe(false);
  expect(pickerEntry(groups, openEntry?.value ?? "")?.label).toBe("Open");
});

test("health dot classes and retry clock are stable", () => {
  expect(healthDotClass("healthy")).toBe("health-healthy");
  expect(healthDotClass("open")).toBe("health-open");
  expect(healthDotClass("unknown")).toBe("health-unknown");
  expect(formatRetryClock(new Date(2026, 0, 8, 9, 7).getTime())).toBe("09:07");
  expect(pausedReason("healthy", undefined)).toBeUndefined();
  expect(pausedReason("open", undefined)).toBe("Tạm ngắt");
});
