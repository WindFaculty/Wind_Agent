import { expect, test } from "bun:test";
import type { CredentialStatus, ModelCatalogEntry, ProviderInfo } from "../../generated/protocol";
import {
  ALL_PROTOCOLS,
  credentialErrorLabel,
  effectiveProviderHealth,
  formatProviderHost,
  isAllowedBaseUrl,
  normalizeProtocols,
  providerRows,
  providerTestErrorLabel,
  providerTestText,
  validateProviderForm,
} from "./providers";

const valid = {
  id: "my-provider_1",
  name: "My provider",
  protocol: "openai_chat" as const,
  base_url: "https://api.example.com/v1",
  auth: "bearer" as const,
};

test("provider id must match [a-z0-9._-]{1,64}", () => {
  expect(validateProviderForm(valid)).toEqual({});
  expect(validateProviderForm({ ...valid, id: "My-Provider" }).id).toBe("formInvalidId");
  expect(validateProviderForm({ ...valid, id: "" }).id).toBe("formInvalidId");
  expect(validateProviderForm({ ...valid, id: "a".repeat(65) }).id).toBe("formInvalidId");
});

test("base URL accepts https everywhere and http only for loopback", () => {
  expect(isAllowedBaseUrl("https://api.example.com/v1")).toBe(true);
  expect(isAllowedBaseUrl("http://localhost:11434/v1")).toBe(true);
  expect(isAllowedBaseUrl("http://127.0.0.1:8080/v1")).toBe(true);
  expect(isAllowedBaseUrl("http://[::1]:8080/v1")).toBe(true);
  expect(isAllowedBaseUrl("http://api.example.com/v1")).toBe(false);
  expect(isAllowedBaseUrl("ftp://example.com")).toBe(false);
  expect(isAllowedBaseUrl("not a url")).toBe(false);
  expect(validateProviderForm({ ...valid, base_url: "http://example.com" }).base_url).toBe(
    "formInvalidUrl",
  );
});

test("empty name and unknown protocol are rejected", () => {
  expect(validateProviderForm({ ...valid, name: "  " }).name).toBe("formInvalidName");
  expect(
    validateProviderForm({
      ...valid,
      protocol: "grpc" as unknown as typeof valid.protocol,
    }).protocol,
  ).toBe("formInvalidProtocol");
});

const provider: ProviderInfo = {
  id: "nvidia",
  name: "NVIDIA NIM",
  protocol: "openai_chat",
  base_url: "https://integrate.api.nvidia.com/v1",
  auth: "bearer",
  builtin: true,
};

const other: ProviderInfo = {
  id: "local",
  name: "Local",
  protocol: "openai_chat",
  base_url: "http://127.0.0.1:11434/v1",
  auth: "bearer",
  builtin: false,
};

function model(overrides: Partial<ModelCatalogEntry>): ModelCatalogEntry {
  return {
    provider_id: "nvidia",
    model_id: "m1",
    display_name: "M1",
    protocol: "openai_chat",
    supports_tools: true,
    supports_reasoning: false,
    has_key: true,
    ...overrides,
  };
}

test("provider rows join providers, credentials and model health", () => {
  const credentials: CredentialStatus[] = [
    { provider_id: "nvidia", has_key: true },
    { provider_id: "local", has_key: false },
  ];
  const models = [
    model({ model_id: "a", health: { state: "healthy" } }),
    model({ model_id: "b", health: { state: "open", retry_at_ms: 1 } }),
    model({ provider_id: "local", model_id: "c", health: { state: "unknown" } }),
  ];
  const rows = providerRows([provider, other], credentials, models);
  expect(rows).toHaveLength(2);
  expect(rows[0]).toMatchObject({
    id: "nvidia",
    hasKey: true,
    modelCount: 2,
    health: "open",
  });
  expect(rows[1]).toMatchObject({
    id: "local",
    hasKey: false,
    modelCount: 1,
    health: "unknown",
  });
});

test("provider rows fall back to unknown health and missing keys", () => {
  const rows = providerRows([provider], [], []);
  expect(rows[0]?.hasKey).toBe(false);
  expect(rows[0]?.modelCount).toBe(0);
  expect(rows[0]?.health).toBe("unknown");
});

test("validateProviderForm accepts all protocols, multi-protocol lists, and x-goog-api-key/none auth", () => {
  expect(
    validateProviderForm({
      ...valid,
      protocol: "gemini_generate_content",
      protocols: [...ALL_PROTOCOLS],
      base_url: "https://generativelanguage.googleapis.com",
      auth: "x-goog-api-key",
    }),
  ).toEqual({});
  expect(
    validateProviderForm({
      ...valid,
      protocol: "ollama",
      base_url: "http://127.0.0.1:8080/v1",
      auth: "none",
    }),
  ).toEqual({});
  expect(normalizeProtocols("anthropic_messages", ["openai_chat", "anthropic_messages", "ollama"])).toEqual([
    "anthropic_messages",
    "openai_chat",
    "ollama",
  ]);
  expect(formatProviderHost("https://api.kira.ai/v1")).toBe("api.kira.ai");
  expect(formatProviderHost("http://127.0.0.1:11434")).toBe("127.0.0.1:11434");
  expect(formatProviderHost("not-a-url")).toBeNull();
});

test("effectiveProviderHealth reflects probe results while preserving open circuit breakers", () => {
  expect(effectiveProviderHealth("unknown", "healthy")).toBe("healthy");
  expect(effectiveProviderHealth("unknown", "open")).toBe("open");
  expect(effectiveProviderHealth("open", "healthy")).toBe("open");
  expect(effectiveProviderHealth("degraded", undefined)).toBe("degraded");

  const rows = providerRows([provider, other], [], [], { nvidia: "healthy", local: "open" });
  expect(rows[0]?.health).toBe("healthy");
  expect(rows[1]?.health).toBe("open");
});

test("provider test and credential errors map to Vietnamese messages", () => {
  expect(providerTestText({ ok: true, latency_ms: 42 })).toBe("Kết nối tốt · 42 ms");
  expect(providerTestText({ ok: true })).toBe("Kết nối tốt.");
  expect(providerTestText({ ok: false, error_code: "rate_limited" })).toContain("giới hạn tốc độ");
  expect(providerTestErrorLabel("unknown-code")).toBe(
    "Lỗi không xác định từ provider.",
  );
  expect(credentialErrorLabel("doubled_paste")).toContain("dán hai lần");
  expect(credentialErrorLabel("bad_format")).toContain("định dạng");
  expect(credentialErrorLabel("something")).toBeNull();
});
