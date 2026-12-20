// Non-generated exhaustiveness guard: adding a SessionUpdate variant without
// handling it here makes `tsc` fail at the `assertNever` call.
import type { SessionUpdate } from "./protocol";

function assertNever(value: never): never {
  throw new Error(`Unhandled session update: ${JSON.stringify(value)}`);
}

export function describeSessionUpdate(update: SessionUpdate): string {
  switch (update.type) {
    case "turn_started":
      return `turn ${update.turn_id}`;
    case "user_message":
      return `user ${update.item_id}`;
    case "agent_message_chunk":
      return `text ${update.item_id}`;
    case "agent_reasoning_chunk":
      return `reasoning ${update.item_id}`;
    case "item_completed":
      return `completed ${update.item_id} (${update.kind})`;
    case "tool_call":
      return `tool ${update.tool_call_id} (${update.kind})`;
    case "tool_call_update":
      return `tool ${update.tool_call_id} ${update.status}`;
    case "permission_requested":
      return `permission ${update.request_id} (${update.category})`;
    case "permission_resolved":
      return `permission ${update.request_id} ${update.decision}`;
    case "changeset_applied":
      return `changeset ${update.changeset_id} (${update.files.length} files)`;
    case "model_call_started":
      return `call ${update.call_id} (${update.protocol})`;
    case "model_call_retrying":
      return `call ${update.call_id} retry #${update.attempt}`;
    case "model_call_finished":
      return `call ${update.call_id} ${update.stop_reason}`;
    case "model_changed":
      return `model ${update.model_ref.model_id}`;
    case "compaction_started":
      return `compaction ${update.tokens_before} tokens`;
    case "compaction_completed":
      return `compaction ${update.tokens_before} -> ${update.tokens_after} tokens`;
    case "todo_updated":
      return `${update.items.length} todo items`;
    case "safety_verdict":
      return `safety ${update.tool_call_id} ${update.verdict}`;
    case "routing_decided":
      return `routing ${update.turn_id} -> ${update.chosen.model_id} (${update.cause})`;
    case "browser_step":
      return `browser ${update.run_id} #${update.step} ${update.action}`;
    case "subagent_started":
      return `subagent ${update.child_session_id} (${update.agent})`;
    case "subagent_finished":
      return `subagent ${update.child_session_id} ${update.status}`;
    case "turn_completed":
      return `turn ${update.turn_id} ${update.state}`;
    case "mode_changed":
      return `mode ${update.previous_mode} -> ${update.mode} (${update.source})`;
    case "plan_proposed":
      return `plan ${update.plan_id} (${update.path})`;
    case "plan_executed":
      return `plan ${update.plan_id} -> ${update.target_session_id} (${update.place})`;
    case "spec_updated":
      return `spec ${update.spec_id} (${update.tasks.length} tasks)`;
    case "skill_activated":
      return `skill ${update.skill_name} (${update.source})`;
    case "hook_ran":
      return `hook ${update.hook_id} ${update.event} (${update.outcome})`;
    case "memory_updated":
      return `memory ${update.memory_id} ${update.scope} ${update.action}`;
    case "checkpoint_created":
      return `checkpoint ${update.checkpoint_id} (${update.kind})`;
    case "rewound":
      return `rewound ${update.checkpoint_id} (${update.scope})`;
    default:
      return assertNever(update);
  }
}
