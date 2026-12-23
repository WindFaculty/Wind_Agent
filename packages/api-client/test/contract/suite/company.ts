/** Shared rules for the company: revisions, employee timestamps and documents. */
import { expect } from "bun:test";

import type { Scenario } from "../suite";

const employeeSpec = (departmentId: string, title = "Kỹ sư") => ({
  name: "An",
  title,
  department_id: departmentId,
  role_template: "worker",
  harness: { type: "native" as const },
  model_policy: { free_first: true, light: [], standard: [], strong: [] },
  skills: [],
  mcp_servers: [],
  acp_agents: [],
  connector_accounts: [],
  execution: "host" as const,
  max_parallel_runs: 1,
  autonomy: "ask_always" as const,
  enabled: true,
});

export const companyScenarios: Scenario[] = [
  {
    name: "công ty: revision, nhân viên và tài liệu",
    needs: [
      "company.org.get",
      "company.org.upsert",
      "company.employee.upsert",
      "company.employee.doc.get",
      "company.employee.doc.update",
      "company.summary",
    ],
    async run({ api }) {
      const organization = await api.company.org.get({});
      expect(Array.isArray(organization.departments)).toBe(true);

      const department = await api.company.org.upsert({
        spec: { name: "Kỹ thuật", enabled: true },
      });
      expect(department.revision).toBeGreaterThan(0);
      expect(department.path).toBe(department.department_id);
      const changed = await api.company.org.upsert({
        department_id: department.department_id,
        spec: { name: "Kỹ thuật 2", enabled: true },
        expected_revision: department.revision,
      });
      expect(changed.revision).not.toBe(department.revision);
      await expect(
        api.company.org.upsert({
          department_id: department.department_id,
          spec: { name: "Kỹ thuật 3", enabled: true },
          expected_revision: department.revision,
        }),
      ).rejects.toMatchObject({
        code: "conflict",
        details: { current_revision: changed.revision },
      });
      await api.company.org.upsert({
        department_id: department.department_id,
        spec: { name: "Kỹ thuật", enabled: true },
        expected_revision: changed.revision,
      });

      const employee = await api.company.employee.upsert({
        spec: employeeSpec(department.department_id),
      });
      const updated = await api.company.employee.upsert({
        employee_id: employee.employee_id,
        spec: employeeSpec(department.department_id, "Kỹ sư chính"),
        expected_revision: employee.revision,
      });
      expect(updated.created_ms).toBe(employee.created_ms);
      expect(updated.spec.title).toBe("Kỹ sư chính");
      await expect(
        api.company.employee.upsert({
          employee_id: employee.employee_id,
          spec: employeeSpec(department.department_id),
          expected_revision: 0,
        }),
      ).rejects.toMatchObject({
        code: "conflict",
        details: { current_revision: updated.revision },
      });

      const doc = await api.company.employee.doc.get({
        employee_id: employee.employee_id,
        kind: "soul",
      });
      expect(doc.kind).toBe("soul");
      const edited = await api.company.employee.doc.update({
        employee_id: employee.employee_id,
        kind: "soul",
        content: "Bạn là nhân viên kiểm thử.\n",
        expected_revision: doc.revision,
      });
      expect(edited.content).toBe("Bạn là nhân viên kiểm thử.\n");
      const reread = await api.company.employee.doc.get({
        employee_id: employee.employee_id,
        kind: "soul",
      });
      expect(reread.content).toBe("Bạn là nhân viên kiểm thử.\n");

      const summary = await api.company.summary({});
      expect(summary.employees_total).toBeGreaterThanOrEqual(1);
      await expect(
        api.company.employee.upsert({ spec: employeeSpec("missing-department") }),
      ).rejects.toMatchObject({ code: "invalid_params" });
    },
  },
];
