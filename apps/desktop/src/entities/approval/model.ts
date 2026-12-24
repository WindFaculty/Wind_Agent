import type { Approval, ApprovalEvent } from "@/shared/api";

/** Keeps the approvals that still wait, oldest first. */
export function applyApprovalEvent(waiting: Approval[], event: ApprovalEvent): Approval[] {
  if (event.type !== "approval.requested" && event.type !== "approval.resolved") return waiting;
  const others = waiting.filter((approval) => approval.approval_id !== event.data.approval_id);
  if (event.data.state === "pending") return [...others, event.data];
  return others.length === waiting.length ? waiting : others;
}
