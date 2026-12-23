/**
 * Company of the mock host: departments, employees, their documents and the
 * company summary. Revisions follow the real host rule: a 53-bit hash of the
 * canonical record, checked against the stored one before each write.
 */
import type {
  CompanySummary,
  Department,
  Employee,
  EmployeeDoc,
  EmployeeDocKind,
  EmployeeSpec,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers } from "../server";
import type { Store } from "../state";

interface DocRecord {
  content: string;
  updated_ms: number;
}

interface CompanyState {
  departments: Map<string, Department>;
  employees: Map<string, Employee>;
  docs: Map<string, DocRecord>;
}

const worlds = new WeakMap<Store, CompanyState>();

function stateOf(store: Store): CompanyState {
  let state = worlds.get(store);
  if (!state) {
    worlds.set(store, (state = { departments: new Map(), employees: new Map(), docs: new Map() }));
  }
  return state;
}

const canonical = (value: unknown): string =>
  JSON.stringify(value, (_, entry: unknown) =>
    entry && typeof entry === "object" && !Array.isArray(entry)
      ? Object.fromEntries(
          Object.entries(entry).sort(([left], [right]) => (left < right ? -1 : 1)),
        )
      : entry,
  );

function revision(value: unknown): number {
  const bytes = new TextEncoder().encode(canonical(value));
  let hash = 0xcbf29ce484222325n;
  for (const byte of bytes) {
    hash ^= BigInt(byte);
    hash = BigInt.asUintN(64, hash * 0x100000001b3n);
  }
  return Number(hash & 0x1fffffffffffffn);
}

function checkRevision(expected: number | undefined, current: number): void {
  if (expected !== undefined && expected !== current) {
    fail("conflict", "Dữ liệu đã đổi ở nơi khác. Hãy đọc lại rồi thử lại.", {
      current_revision: current,
    });
  }
}

function departmentRecord(
  department_id: string,
  spec: Department["spec"],
  path: string,
): Omit<Department, "revision"> {
  return { department_id, spec, path };
}

function employeeDoc(
  employee_id: string,
  kind: EmployeeDocKind,
  record: DocRecord,
): EmployeeDoc {
  return {
    employee_id,
    kind,
    content: record.content,
    max_bytes: 32 * 1024,
    revision: record.updated_ms,
    updated_ms: record.updated_ms,
  };
}

const DOC_DEFAULT: Record<EmployeeDocKind, string> = {
  soul: "# SOUL\n",
  memory: "# MEMORY\n",
};

function employeeOrNotFound(state: CompanyState, employee_id: string): Employee {
  const employee = state.employees.get(employee_id);
  if (!employee) fail("not_found", "Không tìm thấy nhân viên.");
  return employee;
}

export const companyHandlers = {
  "company.org.get": (_, { host }) => {
    const state = stateOf(host.store);
    return {
      departments: [...state.departments.values()].map((item) => structuredClone(item)),
      employees: [...state.employees.values()].map((item) => structuredClone(item)),
      goals: [],
      projects: [],
    };
  },
  "company.org.upsert": (params, { host }) => {
    const state = stateOf(host.store);
    const store = host.store;
    const id = params.department_id ?? store.id("dep");
    if (!params.spec.name.trim()) invalid("spec.name", "Tên phòng ban đang trống.");
    if (params.spec.parent_id !== undefined && !state.departments.has(params.spec.parent_id)) {
      invalid("spec.parent_id", "Không tìm thấy phòng ban cha.");
    }
    const path = params.spec.parent_id
      ? `${state.departments.get(params.spec.parent_id)?.path ?? params.spec.parent_id}/${id}`
      : id;
    const record = departmentRecord(id, structuredClone(params.spec), path);
    const existing = state.departments.get(id);
    checkRevision(params.expected_revision, existing ? existing.revision : 0);
    const department: Department = { ...record, revision: revision(record) };
    state.departments.set(id, department);
    return structuredClone(department);
  },
  "company.employee.upsert": (params, { host }) => {
    const state = stateOf(host.store);
    const store = host.store;
    const id = params.employee_id ?? store.id("emp");
    if (!params.spec.name.trim()) invalid("spec.name", "Tên nhân viên đang trống.");
    if (!state.departments.has(params.spec.department_id)) {
      invalid("spec.department_id", "Không tìm thấy phòng ban.");
    }
    const existing = state.employees.get(id);
    checkRevision(params.expected_revision, existing ? existing.revision : 0);
    const now = store.now();
    const spec: EmployeeSpec = structuredClone(params.spec);
    const employee: Employee = {
      employee_id: id,
      spec,
      revision: now,
      created_ms: existing?.created_ms ?? now,
      updated_ms: now,
    };
    state.employees.set(id, employee);
    return structuredClone(employee);
  },
  "company.employee.enabled.set": (params, { host }) => {
    const state = stateOf(host.store);
    const current = employeeOrNotFound(state, params.employee_id);
    checkRevision(params.expected_revision, current.revision);
    const now = host.store.now();
    const employee: Employee = {
      ...current,
      spec: { ...current.spec, enabled: params.enabled },
      revision: now,
      updated_ms: now,
    };
    state.employees.set(params.employee_id, employee);
    return structuredClone(employee);
  },
  "company.employee.doc.get": (params, { host }) => {
    const state = stateOf(host.store);
    employeeOrNotFound(state, params.employee_id);
    const key = `${params.employee_id}:${params.kind}`;
    const record = state.docs.get(key) ?? {
      content: DOC_DEFAULT[params.kind],
      updated_ms: host.store.now(),
    };
    state.docs.set(key, record);
    return employeeDoc(params.employee_id, params.kind, record);
  },
  "company.employee.doc.update": (params, { host }) => {
    const state = stateOf(host.store);
    employeeOrNotFound(state, params.employee_id);
    const key = `${params.employee_id}:${params.kind}`;
    const current = state.docs.get(key) ?? {
      content: DOC_DEFAULT[params.kind],
      updated_ms: host.store.now(),
    };
    if (params.expected_revision !== undefined && params.expected_revision !== current.updated_ms) {
      fail("invalid_state", "Tài liệu đã đổi ở nơi khác. Hãy đọc lại rồi thử lại.");
    }
    const record: DocRecord = { content: params.content, updated_ms: host.store.now() };
    state.docs.set(key, record);
    return employeeDoc(params.employee_id, params.kind, record);
  },
  "company.summary": (_, { host }) => {
    const state = stateOf(host.store);
    const employees = [...state.employees.values()];
    const summary: CompanySummary = {
      tasks: [],
      runs: [],
      employees_total: employees.length,
      employees_enabled: employees.filter((employee) => employee.spec.enabled).length,
      budgets: [],
    };
    return summary;
  },
} satisfies Handlers;
