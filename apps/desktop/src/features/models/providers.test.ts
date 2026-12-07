import { expect, test } from "bun:test";
import { isAllowedBaseUrl, validateProviderForm } from "./providers";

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
