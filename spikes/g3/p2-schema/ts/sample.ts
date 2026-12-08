import type { SessionUpdate, SessionUpdateNotification } from "./protocol";

function assertNever(value: never): never {
  throw new Error(`unhandled update: ${JSON.stringify(value)}`);
}

export function describeUpdate(update: SessionUpdate): string {
  switch (update.type) {
    case "agent_message_chunk":
      return update.text;
    case "tool_call":
      return `${update.name}(${JSON.stringify(update.arguments)})`;
    case "tool_call_update":
      return `${update.tool_call_id}:${update.status}`;
    case "change_set_applied":
      return `${update.change_set_id}: ${update.files.length} file(s)`;
    default:
      return assertNever(update);
  }
}

export function notificationSeq(notification: SessionUpdateNotification): number {
  return notification.seq;
}
