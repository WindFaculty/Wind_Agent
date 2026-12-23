import { describe, expect, test } from "bun:test";

import type { MethodName } from "../../src/generated/methods";
import { checkParams } from "../../src/mock/validate";

const model_ref = { provider_id: "p", model_id: "m" };
const turn = (block: unknown) => ({ session_id: "s", content: [block] });

describe("parameter check", () => {
  test.each<[MethodName, unknown]>([
    ["system.health", {}],
    ["session.create", { workspace_id: "w", model_ref, permission: "read_only", max_workers: 2 }],
    ["turn.start", turn({ type: "quote", path: "a.md", quote: { exact: "x" } })],
    ["notification.read", { notification_ids: ["n"] }],
  ])("accepts %s", (method, params) => {
    expect(checkParams(method, params)).toBeUndefined();
  });

  test.each<[MethodName, unknown, string]>([
    ["system.health", [], "params"],
    ["system.health", { extra: 1 }, "extra"],
    ["approval.decide", { approval_id: "a", decision: "maybe" }, "decision"],
    ["session.list", {}, "workspace_id"],
    ["session.list", { workspace_id: 1 }, "workspace_id"],
    ["session.list", { workspace_id: "w", limit: 1.5 }, "limit"],
    ["session.list", { workspace_id: "w", limit: -1 }, "limit"],
    ["session.create", { workspace_id: "w", model_ref: { provider_id: "p" } }, "model_ref.model_id"],
    ["session.create", { workspace_id: "w", model_ref, permission: "all" }, "permission"],
    ["turn.start", turn({ type: "text" }), "content[0].text"],
    ["turn.start", turn({ type: "sound" }), "content[0]"],
    ["turn.start", turn({ type: "text", text: "a", bold: true }), "content[0].bold"],
    ["notification.read", { notification_ids: "n" }, "notification_ids"],
  ])("refuses %s %j", (method, params, field) => {
    expect(checkParams(method, params)?.field).toBe(field);
  });
});
