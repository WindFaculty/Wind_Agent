/**
 * Refuses parameters that the real host would not decode. Knows only the parts
 * of JSON Schema that the generated contract uses.
 */
import contract from "../../../../crates/edge/api-v4/schema/api.v4.json";
import type { MethodName } from "../generated/methods";

interface Schema {
  $ref?: string;
  type?: "object" | "array" | "string" | "integer" | "number" | "boolean";
  properties?: Record<string, Schema>;
  required?: string[];
  additionalProperties?: boolean;
  items?: Schema;
  oneOf?: Schema[];
  const?: unknown;
  enum?: unknown[];
  format?: string;
  minimum?: number;
  maximum?: number;
}

export interface Problem {
  /** Such as `content[0].path`. */
  field: string;
  message: string;
}

// The file is generated from the Rust types in exactly this shape.
const { $defs, "x-methods": methods } = contract as unknown as {
  $defs: Record<string, Schema>;
  "x-methods": { name: string; params: string }[];
};
const PARAMS = new Map(methods.map(({ name, params }) => [name, params]));

export function checkParams(method: MethodName, params: unknown): Problem | undefined {
  const name = PARAMS.get(method);
  return name === undefined ? undefined : check(params, { $ref: `#/$defs/${name}` }, "");
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasType(value: unknown, type: NonNullable<Schema["type"]>): boolean {
  if (type === "object") return isObject(value);
  if (type === "array") return Array.isArray(value);
  if (type === "integer") return Number.isInteger(value);
  return typeof value === type;
}

function check(value: unknown, schema: Schema, path: string): Problem | undefined {
  const problem = (message: string, field = path): Problem => ({
    field: field || "params",
    message,
  });
  const at = (key: string): string => (path ? `${path}.${key}` : key);

  if (schema.$ref !== undefined) {
    const target = $defs[schema.$ref.slice("#/$defs/".length)];
    return target && check(value, target, path);
  }
  if (schema.oneOf) return checkOneOf(value, schema.oneOf, path);
  if (schema.const !== undefined && value !== schema.const) return problem("Giá trị không hợp lệ.");
  if (schema.enum && !schema.enum.includes(value)) return problem("Giá trị không hợp lệ.");
  if (schema.type && !hasType(value, schema.type)) return problem("Sai kiểu dữ liệu.");
  if (typeof value === "number") {
    const most = schema.format === "uint32" ? 0xffff_ffff : (schema.maximum ?? Infinity);
    if (value < (schema.minimum ?? -Infinity) || value > most) {
      return problem("Số nằm ngoài giới hạn.");
    }
  }
  if (Array.isArray(value) && schema.items) {
    for (const [index, entry] of value.entries()) {
      const found = check(entry, schema.items, `${path}[${index}]`);
      if (found) return found;
    }
  }
  if (isObject(value) && schema.type === "object") {
    const properties = schema.properties ?? {};
    const missing = schema.required?.find((key) => !Object.hasOwn(value, key));
    if (missing !== undefined) return problem("Thiếu trường bắt buộc.", at(missing));
    for (const [key, entry] of Object.entries(value)) {
      const property = Object.hasOwn(properties, key) ? properties[key] : undefined;
      if (!property) {
        if (schema.additionalProperties === false) return problem("Trường lạ.", at(key));
        continue;
      }
      const found = check(entry, property, at(key));
      if (found) return found;
    }
  }
  return undefined;
}

/** For tagged unions, reports what is wrong inside the branch that the tag names. */
function checkOneOf(value: unknown, branches: Schema[], path: string): Problem | undefined {
  const tagged = branches.find(
    (branch) =>
      isObject(value) &&
      Object.entries(branch.properties ?? {}).some(
        ([key, property]) => property.const !== undefined && value[key] === property.const,
      ),
  );
  if (tagged) return check(value, tagged, path);
  return branches.some((branch) => !check(value, branch, path))
    ? undefined
    : { field: path || "params", message: "Giá trị không hợp lệ." };
}
