import type {
  HookDecl,
  HookView,
  HooksListResult,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";

export const HOOK_EVENT_ORDER = [
  "PreToolUse",
  "PostToolUse",
  "UserPromptSubmit",
  "SessionStart",
  "SessionEnd",
  "Stop",
] as const;

export type HookApprovalStatus = "approved" | "changed" | "unapproved" | "profile";

export function hookApprovalStatus(hook: HookView): HookApprovalStatus {
  if (hook.source === "profile") return "profile";
  if (hook.approved) return "approved";
  if (hook.approved_hash !== undefined) return "changed";
  return "unapproved";
}

export function groupHooksByEvent(hooks: readonly HookView[]): { event: string; hooks: HookView[] }[] {
  const byEvent = new Map<string, HookView[]>();
  for (const hook of hooks) {
    const list = byEvent.get(hook.event) ?? [];
    list.push(hook);
    byEvent.set(hook.event, list);
  }
  const orderedEvents = [
    ...HOOK_EVENT_ORDER.filter((event) => byEvent.has(event)),
    ...[...byEvent.keys()].filter((event) => !(HOOK_EVENT_ORDER as readonly string[]).includes(event)).sort(),
  ];
  return orderedEvents.map((event) => ({
    event,
    hooks: byEvent.get(event) ?? [],
  }));
}

export type ApproveHookOutcome =
  | { ok: true; hash: string }
  | { ok: false; kind: "hook_changed"; currentHash: string; message: string }
  | { ok: false; kind: "invalid_params" | "other"; message: string };

export async function listHooks(
  host: Pick<HostClient, "call">,
  workspaceId: string,
): Promise<HooksListResult> {
  return host.call("hooks/list", { workspace_id: workspaceId });
}

export async function setHookEnabled(
  host: Pick<HostClient, "call">,
  workspaceId: string | undefined,
  hookId: string,
  enabled: boolean,
): Promise<void> {
  await host.call("hooks/set_enabled", {
    ...(workspaceId === undefined ? {} : { workspace_id: workspaceId }),
    hook_id: hookId,
    enabled,
  });
}

export async function approveHook(
  host: Pick<HostClient, "call">,
  workspaceId: string | undefined,
  hookId: string,
  approvedHash: string,
): Promise<ApproveHookOutcome> {
  try {
    const result = await host.call("hooks/approve", {
      ...(workspaceId === undefined ? {} : { workspace_id: workspaceId }),
      hook_id: hookId,
      approved_hash: approvedHash,
    });
    return { ok: true, hash: result.hash };
  } catch (caught) {
    if (caught instanceof RpcCallError) {
      if (caught.data?.code === "hook_changed") {
        return {
          ok: false,
          kind: "hook_changed",
          currentHash: caught.data.current_hash,
          message: vi.hooks.hookChangedError,
        };
      }
      if (caught.data?.code === "invalid_params") {
        return {
          ok: false,
          kind: "invalid_params",
          message: vi.hooks.oversizedOrInvalidError,
        };
      }
      if (caught.message.trim().length > 0) {
        return { ok: false, kind: "other", message: caught.message };
      }
    }
    return { ok: false, kind: "other", message: vi.hooks.approveFailed };
  }
}

export function blankProfileHook(): HookDecl {
  return {
    event: "PreToolUse",
    type: "command",
    command: "",
    on_failure: "ignore",
  };
}

/** Normalizes the profile-hook form draft into the stored declaration. */
export function buildProfileHookDecl(draft: HookDecl): HookDecl {
  const timeout = draft.timeout_secs;
  return {
    event: draft.event,
    type: "command",
    command: draft.command.trim(),
    ...(draft.matcher?.trim() ? { matcher: draft.matcher.trim() } : {}),
    ...(draft.commandWindows?.trim() ? { commandWindows: draft.commandWindows.trim() } : {}),
    ...(timeout !== undefined && Number.isFinite(timeout) && timeout > 0
      ? { timeout_secs: Math.round(timeout) }
      : {}),
    ...(draft.on_failure ? { on_failure: draft.on_failure } : {}),
  };
}

/** Replaces the hook at `index` when editing, otherwise appends the new one. */
export function applyProfileHookEdit(
  existing: readonly HookDecl[],
  editingIndex: number | null,
  decl: HookDecl,
): HookDecl[] {
  if (editingIndex === null) return [...existing, decl];
  return existing.map((entry, index) => (index === editingIndex ? decl : entry));
}
