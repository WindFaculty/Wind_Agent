// Intentionally incomplete: used to prove that exhaustive narrowing fails when a
// SessionUpdate variant is not handled. Not part of the main tsconfig.
import type { SessionUpdate } from "./protocol";

function assertNever(value: never): never {
  throw new Error(`unhandled update: ${JSON.stringify(value)}`);
}

export function describeUpdate(update: SessionUpdate): string {
  switch (update.type) {
    case "agent_message_chunk":
      return update.text;
    case "tool_call":
      return update.name;
    case "tool_call_update":
      return update.status;
    default:
      return assertNever(update);
  }
}
