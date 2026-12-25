import { expect, test } from "bun:test";
import type { Approval, ApprovalState } from "@/shared/api";
import { applyApprovalEvent } from "./model";

const approval = (id: string, state: ApprovalState): Approval => ({
  approval_id: id,
  state,
  can_remember: true,
  category: "command",
  created_ms: 0,
  paths: [],
  source: {},
  summary: "",
});

test("a request waits until it is answered, expired or cancelled", () => {
  const waiting = applyApprovalEvent([], { type: "approval.requested", data: approval("a", "pending") });
  expect(waiting).toHaveLength(1);
  for (const state of ["allowed", "denied", "expired", "cancelled"] as const)
    expect(applyApprovalEvent(waiting, { type: "approval.resolved", data: approval("a", state) })).toEqual([]);
});

test("a replayed request is not listed twice", () => {
  const event = { type: "approval.requested", data: approval("a", "pending") } as const;
  expect(applyApprovalEvent(applyApprovalEvent([], event), event)).toHaveLength(1);
});

test("an answer to an unknown request changes nothing", () => {
  const waiting = [approval("a", "pending")];
  expect(applyApprovalEvent(waiting, { type: "approval.resolved", data: approval("b", "denied") })).toBe(waiting);
});
