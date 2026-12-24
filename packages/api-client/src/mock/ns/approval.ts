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
  "approval.decide": ({ approval_id, decision, remember, comment }, { host }) => {
    const approval = host.store.approvals.get(approval_id);
    if (!approval) fail("not_found", "Không tìm thấy yêu cầu duyệt.");
    if (approval.state !== "pending") {
      fail("approval_expired", "Yêu cầu duyệt này không còn chờ.", { state: approval.state });
    }
    if (remember && !approval.can_remember) invalid("remember", "Yêu cầu này không ghi nhớ được.");
    const run = approval.source.turn_id ? host.turns.runs.get(approval.source.turn_id) : undefined;
    if (remember && decision === "allow" && approval.command) {
      host.turns.remembered.add(approval.command);
    }
    host.store.resolveApproval(approval, decision === "allow" ? "allowed" : "denied");
    run?.decided(approval, decision);
    const text = comment?.trim();
    const sessionId = approval.source.session_id;
    if (text && sessionId !== undefined) {
      const record = host.store.sessions.get(sessionId);
      if (record) {
        host.store.addItem(
          record,
          { type: "user_message", content: [{ type: "text", text }], origin: "user", spoken: false },
          true,
          approval.source.turn_id,
        );
      }
    }
    return {};
  },
} satisfies Handlers;
