/**
 * The single entry point every feature calls.
 *
 * Features never import the mock or Tauri transports directly; they call
 * `call`/`subscribe` here (or the React Query helpers built on them). That is
 * what makes "UI does not know where the data came from" true rather than
 * aspirational (`wind_agent_v1.md` section 5).
 */
import { useMutation, useQuery, type UseMutationResult, type UseQueryResult } from "@tanstack/react-query";
import { useEffect } from "react";
import type { CommandArgs, CommandMap, CommandName } from "../../bindings";
import type { DesktopEventHandler, DesktopEventName } from "../types/events";
import { hasMockHandler, invokeMock, subscribeMockEvent } from "./mock";
import { invokeReal, subscribeReal } from "./tauri";
import { isMockMode, onTransportModeChange } from "./transport";

export async function call<C extends CommandName>(
  command: C,
  args: CommandArgs[C],
): Promise<CommandMap[C]> {
  if (isMockMode() && hasMockHandler(command)) {
    return (await invokeMock(command, args)) as CommandMap[C];
  }
  return invokeReal(command, args);
}

export function subscribe<K extends DesktopEventName>(
  name: K,
  handler: DesktopEventHandler<K>,
): () => void {
  if (isMockMode()) return subscribeMockEvent(name, handler);
  return subscribeReal(name, handler);
}

/** Query key convention: `[command, args]`, feature-scoped suffixes allowed. */
export function desktopQueryKey<C extends CommandName>(
  command: C,
  args: CommandArgs[C],
): [C, CommandArgs[C], number] {
  // The revision in the key forces a refetch when the transport mode flips,
  // because the same key would otherwise be served from the mock cache.
  return [command, args, transportRevision()];
}

let revision = 0;
const revisionListeners = new Set<() => void>();

onTransportModeChange(() => {
  revision += 1;
  for (const listener of revisionListeners) listener();
});

function transportRevision(): number {
  return revision;
}

export function useDesktopQuery<C extends CommandName>(
  command: C,
  args: CommandArgs[C],
  options?: { enabled?: boolean; refetchIntervalMs?: number },
): UseQueryResult<CommandMap[C], Error> {
  return useQuery({
    queryKey: desktopQueryKey(command, args),
    queryFn: () => call(command, args),
    enabled: options?.enabled ?? true,
    refetchInterval: options?.refetchIntervalMs,
  });
}

export function useDesktopCommand<C extends CommandName>(
  command: C,
): UseMutationResult<CommandMap[C], Error, CommandArgs[C]> {
  return useMutation({
    mutationFn: (args: CommandArgs[C]) => call(command, args),
  });
}

/**
 * Subscribes for the lifetime of the component. When the mock transport is on,
 * the mock bus drives it; in real mode the Tauri event plane does (or nothing,
 * while the plane does not exist yet).
 */
export function useDesktopEvents<K extends DesktopEventName>(
  names: readonly K[],
  handler: DesktopEventHandler<K>,
): void {
  useEffect(() => {
    const offs = names.map((name) => subscribe(name, handler));
    return () => {
      for (const off of offs) off();
    };
    // `names` is a literal tuple at every call site; `handler` is recreated but
    // subscriptions are cheap and the effect must not depend on identity.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [names.join("|"), transportRevision()]);
}
