/**
 * The Tauri bridge, typed by hand.
 *
 * `tauri.conf.json` sets `app.withGlobalTauri: true`, so the runtime injects
 * `window.__TAURI__` and the `@tauri-apps/api` npm package is not needed. The
 * global is declared here rather than imported from a dependency so that a
 * renamed or missing bridge fails to compile instead of failing on first click.
 */
interface TauriEventBridge {
  listen?: (
    event: string,
    handler: (event: { payload: unknown }) => void,
  ) => Promise<() => void>;
}

interface TauriBridge {
  core: {
    invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
  };
  /** Present on builds that expose the event plane; optional until then. */
  event?: TauriEventBridge;
}

declare global {
  interface Window {
    readonly __TAURI__?: TauriBridge;
  }
}

import type { CommandArgs, CommandMap, CommandName } from "../bindings";

/**
 * Raised when a Tauri command returns an error. The Rust side maps every
 * `AppError` variant to a string, so the payload is intentionally opaque here.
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
 * `CommandArgs[C]` decides arity: a command whose args are `undefined` takes no
 * argument at all, and a command that declares fields takes exactly one object.
 * Spreading the tuple is what lets the two shapes share one call signature --
 * with a plain optional parameter, `call("set_budget", { budget_usd })` would
 * compile and silently send the wrong key name to Rust.
 */
export async function invokeTauri<C extends CommandName>(
  command: C,
  args?: CommandArgs[C],
): Promise<CommandMap[C]> {
  const bridge = window.__TAURI__;
  if (!bridge) {
    throw new CommandError(command, "the Tauri bridge is missing (window.__TAURI__)");
  }
  try {
    return (await bridge.core.invoke(command, args as Record<string, unknown> | undefined)) as CommandMap[C];
  } catch (error) {
    throw new CommandError(command, error instanceof Error ? error.message : String(error));
  }
}
