/**
 * The Tauri bridge, typed by hand.
 *
 * `tauri.conf.json` sets `app.withGlobalTauri: true`, so the runtime injects
 * `window.__TAURI__` and the `@tauri-apps/api` npm package is not needed. The
 * global is declared here rather than imported from a dependency so that a
 * renamed or missing bridge fails to compile instead of failing on first click.
 */
interface TauriBridge {
  core: {
    invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
  };
}

declare global {
  interface Window {
    readonly __TAURI__?: TauriBridge;
  }
}

import type { CommandArgs, CommandMap, CommandName } from "../bindings";

/**
 * Raised when a Tauri command returns an error. The Rust side maps every
 * `AppError` variant to a string, so the payload is intentionally opaque here;
 * `AppError` lives in `apps/desktop-app/src/core.rs` and has five variants.
 */
export class CommandError extends Error {
  readonly command: CommandName;

  constructor(command: CommandName, message: string) {
    super(message);
    this.name = "CommandError";
    this.command = command;
  }
}

/**
 * Clears the shared error banner after a command succeeds.
 *
 * `ui/core.js:56-61` did this inside `call`, so the banner was last-write-wins:
 * any success dismissed the last failure, and the caller alone decided the
 * wording of a failure. That split is preserved deliberately -- this sink can
 * only *clear*. It cannot set, so it holds no state of its own and cannot
 * accumulate a message the way the old `state` object did.
 *
 * It exists because `call` sits below React: the banner lives in the provider
 * (`lib/desktop.tsx`), which registers the sink on mount. Without it the port
 * drops a behaviour the old renderer had, and the symptom is a red banner that
 * follows the user across every tab long after the host recovered -- which is
 * what the offline walkthrough caught.
 */
type SuccessSink = () => void;
let onSuccess: SuccessSink | null = null;

export function reportSuccess(sink: SuccessSink | null): void {
  onSuccess = sink;
}

/**
 * `CommandArgs[C]` decides arity: a command whose args are `undefined` takes no
 * argument at all, and a command that declares fields takes exactly one object.
 * Spreading the tuple is what lets the two shapes share one call signature --
 * with a plain optional parameter, `call("set_budget", { budget_usd })` would
 * compile and silently send the wrong key name to Rust.
 */
type ArgsFor<C extends CommandName> = CommandArgs[C] extends undefined
  ? [args?: undefined]
  : [args: CommandArgs[C]];

export async function call<C extends CommandName>(
  command: C,
  ...args: ArgsFor<C>
): Promise<CommandMap[C]> {
  const bridge = window.__TAURI__;
  if (!bridge) {
    throw new CommandError(command, "the Tauri bridge is missing (window.__TAURI__)");
  }
  try {
    const result = (await bridge.core.invoke(command, args[0])) as CommandMap[C];
    onSuccess?.();
    return result;
  } catch (error) {
    throw new CommandError(command, error instanceof Error ? error.message : String(error));
  }
}
