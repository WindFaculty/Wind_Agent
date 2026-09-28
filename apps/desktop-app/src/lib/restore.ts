/**
 * The run handle the window remembers across restarts, ported from
 * `ui/commands.js:110-146`.
 *
 * The stored value is a **contract with installs that predate this rewrite** —
 * the same `localStorage` key and the same field names, so a window written by
 * the old renderer still restores here and vice versa. That is why the record
 * is read as `unknown` and validated field by field instead of being cast to a
 * type: a key from an older build must degrade to "no run remembered", never to
 * a half-initialised session.
 */
import type { MissionAcceptance } from "../bindings";

/** `ui/core.js:19` — unchanged, because existing installs wrote this key. */
export const RESTORE_KEY = "windagent.active-run.v1";

export interface RememberedRun {
  session_id: string;
  operation_id: string;
}

function storage(): Storage | null {
  // Private-mode Safari and a locked-down webview both throw on access.
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

export function rememberRun(acceptance: MissionAcceptance): void {
  try {
    storage()?.setItem(
      RESTORE_KEY,
      JSON.stringify({
        session_id: acceptance.session_id,
        operation_id: acceptance.operation_id,
        saved_at: Date.now(),
      }),
    );
  } catch {
    // Losing the ability to remember is not worth failing a mission over.
  }
}

export function forgetRun(): void {
  try {
    storage()?.removeItem(RESTORE_KEY);
  } catch {
    // Same reasoning as above.
  }
}

export function rememberedRun(): RememberedRun | null {
  try {
    const raw = storage()?.getItem(RESTORE_KEY);
    if (!raw) return null;
    const saved: unknown = JSON.parse(raw);
    if (typeof saved !== "object" || saved === null) return null;
    const { session_id: sessionId, operation_id: operationId } = saved as Record<string, unknown>;
    if (typeof sessionId !== "string" || sessionId === "") return null;
    return {
      session_id: sessionId,
      operation_id: typeof operationId === "string" ? operationId : "",
    };
  } catch {
    return null;
  }
}
