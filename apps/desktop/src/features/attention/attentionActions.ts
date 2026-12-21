import type { OrchApprovalDecision } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type {
  ApprovalAttentionItem,
  GateAttentionItem,
  QuestionAttentionItem,
} from "./attentionModel";

export interface ActionOutcome {
  error?: string;
  /** True when the failure was not an RPC error (the request id may be reused). */
  network?: boolean;
  conflict?: boolean;
}

export interface ErrorMapping {
  text: string;
  conflict: boolean;
  refresh: boolean;
}

export function attentionError(error: unknown): ErrorMapping {
  const code = error instanceof RpcCallError ? error.data?.code : undefined;
  switch (code) {
    case "answer_conflict":
      return { text: vi.attention.conflict, conflict: true, refresh: true };
    case "lifecycle_conflict":
      return { text: vi.attention.expired, conflict: false, refresh: true };
    case "invalid_params":
      return { text: vi.attention.invalidOption, conflict: false, refresh: false };
    case "not_found":
      return { text: vi.attention.notFound, conflict: false, refresh: true };
    case "request_conflict":
      return { text: vi.attention.requestConflict, conflict: false, refresh: false };
    case "policy_denied":
      return { text: vi.attention.policyDenied, conflict: false, refresh: false };
    case "run_state_conflict":
      return { text: vi.attention.stale, conflict: false, refresh: true };
    default:
      return { text: vi.attention.actionFailed, conflict: false, refresh: false };
  }
}

export function actionOutcome(error: unknown): ActionOutcome {
  const mapping = attentionError(error);
  return {
    error: mapping.text,
    network: !(error instanceof RpcCallError),
    conflict: mapping.conflict,
  };
}

export type GateSubmit = (
  item: GateAttentionItem,
  resolution: string,
  requestId: string,
) => Promise<ActionOutcome>;

export type QuestionSubmit = (
  item: QuestionAttentionItem,
  body: string,
  requestId: string,
) => Promise<ActionOutcome>;

export type ApprovalSubmit = (
  item: ApprovalAttentionItem,
  decision: OrchApprovalDecision,
  body: string,
  requestId: string,
) => Promise<ActionOutcome>;
