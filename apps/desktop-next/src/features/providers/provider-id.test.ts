import { expect, test } from "bun:test";
import { providerId } from "./provider-id";

test("a Vietnamese name gives an id the host accepts", () => {
  expect(providerId("  Máy chủ Đà Nẵng (2) ")).toBe("may-chu-da-nang-2");
  expect(providerId("***")).toBe("");
});
