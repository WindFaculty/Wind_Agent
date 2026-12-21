import { expect, test } from "bun:test";
import type { UpdateEnvelope } from "../client";
import { createMockHost } from "./index";

test("mock host serves PH21 look around, memory upkeep and employee docs", async () => {
  const host = createMockHost();
  const updates: UpdateEnvelope[] = [];
  host.subscribe((envelope) => updates.push(envelope));

  const listed = await host.call("look_around/list", {});
  expect(listed.reports.length).toBe(1);
  const ran = await host.call("look_around/run_now", {});
  expect(ran.report.trigger_kind).toBe("manual");
  expect(ran.report.status).toBe("ok");
  expect(
    updates.some(
      (envelope) =>
        envelope.method === "host/update" &&
        envelope.params.update.type === "look_around_changed" &&
        envelope.params.update.report_id === ran.report.id,
    ),
  ).toBe(true);
  const dismissed = await host.call("look_around/dismiss", { report_id: ran.report.id });
  expect(dismissed.report_id).toBe(ran.report.id);
  expect(dismissed.dismissed_ms).toBeGreaterThan(0);

  const upkeep = await host.call("memory/upkeep/run", { scope: "user" });
  expect(upkeep.report.status).toBe("no_changes");
  const upkeepList = await host.call("memory/upkeep/list", { scope: "user" });
  expect(upkeepList.reports.some((report) => report.id === upkeep.report.id)).toBe(true);

  const org = await host.call("company/org/get", {});
  const employee = org.employees[0]!;
  expect(employee.id).toBe("emp-mock-1");
  const soul = await host.call("company/employee/doc/get", {
    employee_id: employee.id,
    kind: "soul",
  });
  expect(soul.max_bytes).toBe(2048);
  expect(soul.content).toContain("An Nguyễn");
  const memory = await host.call("company/employee/doc/get", {
    employee_id: employee.id,
    kind: "memory",
  });
  const saved = await host.call("company/employee/doc/update", {
    employee_id: employee.id,
    kind: "memory",
    content: "Dòng 1\r\nDòng 2",
    expected_updated_ms: memory.updated_ms,
  });
  expect(saved.content).toBe("Dòng 1\nDòng 2");
  expect(saved.max_bytes).toBe(4096);
  expect(saved.updated_ms).toBeGreaterThan(memory.updated_ms);
});
