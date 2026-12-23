import { fail } from "../fail";
import type { Handlers } from "../server";
import { acceptContent, textOf } from "../turns";

export const turnHandlers = {
  "turn.start": ({ session_id, content, model_ref }, { host }) => ({
    turn: host.turns.start(host.store.record(session_id), content, model_ref),
  }),
  "turn.cancel": ({ session_id, turn_id }, { host }) => {
    const record = host.store.record(session_id);
    if (!record.turns.some((turn) => turn.turn_id === turn_id)) {
      fail("not_found", "Không tìm thấy lượt.");
    }
    // Cancelling a finished turn is not an error: the two can cross on the wire.
    host.turns.runs.get(turn_id)?.cancel();
    return {};
  },
  "turn.steer": ({ session_id, turn_id, content }, { host }) => {
    const record = host.store.record(session_id);
    const run = host.turns.runs.get(turn_id);
    if (!run || run.record !== record) return { accepted: false };
    const accepted = acceptContent(host.store, content);
    run.steering.push(textOf(accepted));
    host.store.addItem(
      record,
      { type: "user_message", content: accepted, origin: "user", spoken: false },
      true,
      turn_id,
    );
    return { accepted: true };
  },
} satisfies Handlers;
