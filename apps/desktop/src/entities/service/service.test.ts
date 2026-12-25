import { expect, test } from "bun:test";
import type { ServiceState, ServiceStatus } from "@/shared/api";
import { applySystemEvent, serviceWords, troubled } from "./model";

const START: ServiceStatus[] = [
  { name: "vm", state: "disabled", reason: "Máy này chưa bật ảo hóa." },
  { name: "code", state: "ready" },
];
const after = (state: ServiceState) =>
  troubled(applySystemEvent(START, { type: "service.changed", data: { name: "code", state } })).map(serviceWords);

test("a service that stopped by itself is named, one that is off or starting is not", () => {
  expect(after("restarting")).toEqual(["Phân tích mã đang khởi động lại"]);
  expect(after("failed")).toEqual(["Phân tích mã đang lỗi, sẽ tự thử lại"]);
  for (const calm of ["starting", "disabled", "ready"] as const) expect(after(calm)).toEqual([]);
});

test("a whole new status replaces what was known", () => {
  const services: ServiceStatus[] = [{ name: "gateway", state: "failed" }];
  const status = { host_version: "1", phase: "ready", services } as const;
  expect(applySystemEvent(START, { type: "status.changed", data: status })).toEqual(services);
});

test("a notice changes no service", () => {
  expect(applySystemEvent(START, { type: "notice", data: { level: "info", message: "x" } })).toBe(START);
});
