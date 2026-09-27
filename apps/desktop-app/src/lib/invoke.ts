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

import type { CommandMap } from "../bindings";

/** Every command name the renderer may call. */
export type CommandName = keyof CommandMap;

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

export async function call<C extends CommandName>(
  command: C,
  args?: Record<string, unknown>,
): Promise<CommandMap[C]> {
  const bridge = window.__TAURI__;
  if (!bridge) {
    throw new CommandError(command, "the Tauri bridge is missing (window.__TAURI__)");
  }
  try {
    return (await bridge.core.invoke(command, args)) as CommandMap[C];
  } catch (error) {
    throw new CommandError(command, error instanceof Error ? error.message : String(error));
  }
}
