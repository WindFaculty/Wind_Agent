/**
 * The Tauri side of the transport.
 *
 * Commands use the hand-typed bridge in `lib/invoke.ts` (declared there, with
 * the optional event plane) and the `withGlobalTauri` runtime.
 *
 * Events: the backend event plane does not exist yet (`wind_agent_v1.md`
 * section 7; producers land with backend branches). `subscribe` therefore has
 * two paths:
 *
 *   1. `window.__TAURI__.event.listen` when the bridge exposes it;
 *   2. otherwise nothing — pages must not assume the subscription fires.
 *
 * Polling fallbacks (`agent_events_poll`) are a page-level concern, not a
 * transport one; the Agent feature uses the command directly.
 */
import type { CommandArgs, CommandMap, CommandName } from "../../bindings";
import { invokeTauri } from "../../lib/invoke";
import type { DesktopEvent, DesktopEventHandler, DesktopEventName } from "../types/events";

export async function invokeReal<C extends CommandName>(
  command: C,
  args: CommandArgs[C],
): Promise<CommandMap[C]> {
  return invokeTauri(command, args);
}

export function subscribeReal<K extends DesktopEventName>(
  name: K,
  handler: DesktopEventHandler<K>,
): () => void {
  const listen = window.__TAURI__?.event?.listen;
  if (!listen) {
    // No event plane on this build. Callers that need fresh data use queries.
    return () => {};
  }
  let disposed = false;
  let unlisten: (() => void) | null = null;
  void listen(name, (message: { payload: unknown }) => {
    handler({ name, seq: 0, at: Date.now(), payload: message.payload as DesktopEvent<K>["payload"] });
  }).then((off: () => void) => {
    if (disposed) off();
    else unlisten = off;
  });
  return () => {
    disposed = true;
    unlisten?.();
  };
}
