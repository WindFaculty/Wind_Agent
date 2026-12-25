import { defineLive, useLive, type Approval } from "@/shared/api";
import { applyApprovalEvent } from "./model";

const approvalsLive = defineLive<null, Approval[], "approval">({
  key: () => "pending",
  topic: () => "approval",
  load: async (client) => {
    const { items, watermark } = await client.approval.list({ state: "pending", limit: 100 });
    return { data: items.toReversed(), watermark };
  },
  apply: applyApprovalEvent,
});

const NONE: never[] = [];

/** Requests from every session and run that wait for the user. */
export function useWaitingApprovals() {
  const state = useLive(approvalsLive, null);
  return state.status === "ready" ? state.data : NONE;
}
