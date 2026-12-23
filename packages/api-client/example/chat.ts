/**
 * The data side of a chat screen, with no DOM: this is the part to copy into a
 * real interface. `render` receives the whole state after every change.
 */
import {
  applySessionEvent,
  isApiError,
  sessionView,
  type Approval,
  type ApprovalDecision,
  type Client,
  type ModelRef,
  type SessionView,
} from "../src";

export interface ChatState {
  view: SessionView;
  /** Approvals of this session that still wait. */
  approvals: Approval[];
  error?: string;
}

export interface Chat {
  send(text: string): Promise<void>;
  stop(): Promise<void>;
  decide(approvalId: string, decision: ApprovalDecision): Promise<void>;
}

export async function openChat(
  api: Client,
  workspace_id: string,
  model_ref: ModelRef,
  render: (state: ChatState) => void,
): Promise<Chat> {
  const { session } = await api.session.create({ workspace_id, model_ref });
  const session_id = session.session_id;

  // Snapshot first, then subscribe from its watermark: nothing is lost or repeated.
  const snapshot = await api.session.get({ session_id });
  const waiting = () => api.approval.list({ session_id, state: "pending" });
  const pending = await waiting();
  const state: ChatState = { view: sessionView(snapshot), approvals: pending.items };

  await api.event.subscribe(
    [
      { topic: `session:${session_id}`, since: snapshot.watermark },
      { topic: "approval", since: pending.watermark },
    ],
    (event) => {
      if (event.type === "approval.requested" || event.type === "approval.resolved") {
        if (event.data.source.session_id !== session_id) return;
        const others = state.approvals.filter((a) => a.approval_id !== event.data.approval_id);
        state.approvals = event.type === "approval.requested" ? [...others, event.data] : others;
      } else {
        state.view = applySessionEvent(state.view, event);
      }
      render(state);
    },
    {
      // The client calls this when events were lost: reload and continue from there.
      async onResync(topic) {
        if (topic === "approval") {
          const fresh = await waiting();
          state.approvals = fresh.items;
          render(state);
          return fresh.watermark;
        }
        const fresh = await api.session.get({ session_id });
        state.view = sessionView(fresh);
        render(state);
        return fresh.watermark;
      },
    },
  );
  render(state);

  const attempt = async (run: () => Promise<unknown>): Promise<void> => {
    delete state.error;
    try {
      await run();
    } catch (error) {
      // `message` of an ApiError is Vietnamese, ready to show.
      if (!isApiError(error)) throw error;
      state.error = error.message;
    }
    render(state);
  };

  return {
    send: (text) =>
      attempt(async () => {
        const content = [{ type: "text" as const, text }];
        const turn_id = state.view.session.active_turn_id;
        if (turn_id) {
          const { accepted } = await api.turn.steer({ session_id, turn_id, content });
          if (accepted) return;
        }
        await api.turn.start({ session_id, content });
      }),
    stop: () =>
      attempt(async () => {
        const turn_id = state.view.session.active_turn_id;
        if (turn_id) await api.turn.cancel({ session_id, turn_id });
      }),
    decide: (approval_id, decision) =>
      attempt(() => api.approval.decide({ approval_id, decision })),
  };
}
