import type { CommandName } from "./bindings";

/**
 * Commands the renderer actually invokes, in the order `main.rs:362-393`
 * registers them.
 *
 * This list is not decorative. It is reconciled against the
 * `generate_handler!` block in `apps/desktop-app/src/main.rs` in **both**
 * directions by `every_renderer_command_is_registered` and
 * `every_registered_command_is_used_or_declared_unused` in
 * `tests/ui_contract.rs`, so this file cannot drift from the Rust surface
 * without a red test.
 *
 * `satisfies readonly CommandName[]` closes the third relation at compile
 * time: a name here that `CommandMap` in `bindings.ts` does not describe is a
 * type error, not a runtime `undefined` property read.
 */
export const RENDERER_COMMANDS = [
  "app_status",
  "onboarding",
  "set_workspace",
  "set_budget",
  "set_model",
  "set_recording_profile",
  "start_host",
  "stop_host",
  "save_credential",
  "delete_credential",
  "set_privacy_mode",
  "write_provider_profile",
  "probe_dependencies",
  "list_tasks",
  "complete_task",
  "accept_mission",
  "poll_operation",
  "cancel_operation",
  "operation_for_task",
  "open_run",
  "poll_run",
  "apply_control",
  "emergency_stop",
  "integration_status",
  "grants",
  "settings_snapshot",
  "diagnostic_export",
  "router_snapshot",
  "router_save_provider",
  "router_remove_provider",
  "router_select_provider",
  "router_probe",
  "router_save_credential",
  "router_delete_credential",
  "router_usage",
] as const satisfies readonly CommandName[];

/**
 * Commands `main.rs` registers that no page calls.
 *
 * All three are byte-for-byte duplicates of a sibling command rather than
 * distinct behaviour, which is why none of them has ever been needed:
 *
 * - `cancel_execution` (main.rs:223-231) — identical body to `cancel_operation`
 * - `run_snapshot` (main.rs:255-260) — identical body to `open_run`
 * - `get_task` (main.rs:196-200) — the `get_task` request; `poll_run` answers the
 *   same question as part of `RunPoll.task`
 *
 * Kept declared rather than deleted: removing a command changes the IPC
 * surface, and that decision belongs to the control-plane owners, not to a
 * renderer migration. Every one of them must stay listed here, because
 * `every_registered_command_is_used_or_declared_unused` fails on an
 * unrecognised leftover -- which is the whole point. A command added to
 * `main.rs` and never wired up stops passing silently.
 */
export const UNUSED_COMMANDS = [
  "cancel_execution",
  "get_task",
  "run_snapshot",
] as const satisfies readonly CommandName[];
