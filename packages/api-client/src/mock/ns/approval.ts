import { fail, invalid } from "../fail";
import { newestFirst } from "../page";
import type { Handlers } from "../server";

export const approvalHandlers = {
  "approval.list": (params, { host }) => {
    const matches = [...host.store.approvals.values()].filter(
      (entry) =>
        (!params.state || entry.state === params.state) &&
        (!params.session_id || entry.source.session_id === params.session_id),
    );
    return {
      ...newestFirst(matches, (entry) => [entry.created_ms, entry.approval_id], params),
      watermark: host.bus.watermark("approval"),
    };
  },
  "approval.decide": ({ approval_id, decision, remember }, { host }) => {
    const approval = host.store.approvals.get(approval_id);
    if (!approval) fail("not_found", "Không tìm thấy yêu cầu duyệt.");
    if (approval.state !== "pending") {
      fail("approval_expired", "Yêu cầu duyệt này không còn chờ.", { state: approval.state });
    }
    if (decision !== "allow" && decision !== "deny") invalid("decision", "Quyết định không hợp lệ.");
    if (remember && !approval.can_remember) invalid("remember", "Yêu cầu này không ghi nhớ được.");
    const run = approval.source.turn_id ? host.turns.runs.get(approval.source.turn_id) : undefined;
    if (remember && decision === "allow" && approval.command) {
      host.turns.remembered.add(approval.command);
    }
    host.store.resolveApproval(approval, decision === "allow" ? "allowed" : "denied");
    run?.decided(approval, decision);
    return {};
  },
} satisfies Handlers;
