/**
 * State kept current by events: load a snapshot, then apply every event that
 * follows its watermark. Screens that show the same thing share one copy.
 */
import type { Client, EventOf, Subscription, Topic, Watermark } from "@windagent/api-client";
import { ApiError } from "@windagent/api-client";
import { useEffect, useMemo, useSyncExternalStore } from "react";
import { createStore, type StoreApi } from "zustand/vanilla";
import { useClient } from "./context";

export type LiveState<S> =
  | { status: "loading" }
  | { status: "ready"; data: S }
  | { status: "error"; error: ApiError; retry(): void };

export interface LiveDef<A, S, N extends Topic> {
  /** Tells copies apart. */
  key(arg: A): string;
  topic(arg: A): N;
  load(client: Client, arg: A): Promise<{ data: S; watermark: Watermark }>;
  /** Returns the same object when the event changes nothing here. */
  apply?(data: S, event: EventOf<N>, arg: A): S;
  /** `true` for an event that says something changed but not what it is now: loads again. */
  reloads?(event: EventOf<N>, arg: A): boolean;
}

/** A closed screen keeps its state this long, so coming back is instant. */
const KEEP_MS = 10_000;

const asApiError = (error: unknown): ApiError =>
  error instanceof ApiError
    ? error
    : new ApiError({ code: "internal", message: String(error), retryable: false });

export class Live<A, S, N extends Topic> {
  readonly store: StoreApi<LiveState<S>> = createStore(() => ({ status: "loading" }));
  private users = 0;
  /** Changes on every start and stop; work of an old run is dropped. */
  private run = 0;
  private subscription: Subscription | undefined;
  private expiry: ReturnType<typeof setTimeout> | undefined;
  /** Set while a reload runs; `again` when another change arrived meanwhile. */
  private reloading: { again: boolean } | undefined;

  constructor(
    private readonly client: Client,
    private readonly def: LiveDef<A, S, N>,
    private readonly arg: A,
    private readonly onIdle: () => void,
  ) {}

  retain(): () => void {
    clearTimeout(this.expiry);
    if (this.users++ === 0 && !this.subscription) void this.start();
    return () => {
      if (--this.users > 0) return;
      this.expiry = setTimeout(() => {
        this.stop();
        this.onIdle();
      }, KEEP_MS);
    };
  }

  update(change: (data: S) => S): void {
    const state = this.store.getState();
    if (state.status !== "ready") return;
    const data = change(state.data);
    if (data !== state.data) this.store.setState({ status: "ready", data }, true);
  }

  private async reload(): Promise<void> {
    if (this.reloading) {
      this.reloading.again = true;
      return;
    }
    const run = this.run;
    const state = (this.reloading = { again: false });
    try {
      do {
        state.again = false;
        const { data } = await this.def.load(this.client, this.arg);
        if (run !== this.run) return;
        this.store.setState({ status: "ready", data }, true);
      } while (state.again);
    } catch (error) {
      if (run === this.run) this.fail(error);
    } finally {
      if (this.reloading === state) this.reloading = undefined;
    }
  }

  private fail(error: unknown): void {
    this.stop();
    const retry = () => {
      this.store.setState({ status: "loading" }, true);
      void this.start();
    };
    this.store.setState({ status: "error", error: asApiError(error), retry }, true);
  }

  async start(): Promise<void> {
    const run = ++this.run;
    const load = async (): Promise<Watermark> => {
      const { data, watermark } = await this.def.load(this.client, this.arg);
      if (run === this.run) this.store.setState({ status: "ready", data }, true);
      return watermark;
    };
    const fail = (error: unknown) => {
      if (run === this.run) this.fail(error);
    };
    try {
      const since = await load();
      if (run !== this.run) return;
      const topic = this.def.topic(this.arg);
      const subscription = await this.client.event.subscribe(
        [{ topic, since }],
        (event) => {
          if (run !== this.run) return;
          // The client only delivers events of the topic it was given.
          const own = event as unknown as EventOf<N>;
          if (this.def.reloads?.(own, this.arg)) void this.reload();
          else this.update((data) => this.def.apply?.(data, own, this.arg) ?? data);
        },
        { onResync: load, onError: (_topic, error) => fail(error) },
      );
      if (run === this.run) this.subscription = subscription;
      else void subscription.close();
    } catch (error) {
      fail(error);
    }
  }

  stop(): void {
    this.run++;
    this.reloading = undefined;
    void this.subscription?.close();
    this.subscription = undefined;
  }
}

type AnyLive = Live<never, never, Topic>;
const registries = new WeakMap<Client, Map<object, Map<string, AnyLive>>>();

/** The one copy of this data that everybody shares. */
export function liveOf<A, S, N extends Topic>(client: Client, def: LiveDef<A, S, N>, arg: A): Live<A, S, N> {
  let defs = registries.get(client);
  if (!defs) registries.set(client, (defs = new Map()));
  let copies = defs.get(def);
  if (!copies) defs.set(def, (copies = new Map()));
  const key = def.key(arg);
  const known = copies.get(key) as unknown as Live<A, S, N> | undefined;
  if (known) return known;
  const live = new Live(client, def, arg, () => copies.delete(key));
  copies.set(key, live as unknown as AnyLive);
  return live;
}

export const defineLive = <A, S, N extends Topic>(def: LiveDef<A, S, N>): LiveDef<A, S, N> => def;

/** Changes a live state from outside its topic, such as adding older history. */
export function updateLive<A, S, N extends Topic>(
  client: Client,
  def: LiveDef<A, S, N>,
  arg: A,
  change: (data: S) => S,
): void {
  liveOf(client, def, arg).update(change);
}

const LOADING = { status: "loading" } as const;
const none = () => () => {};

/** Pass `undefined` while there is nothing to show yet. */
export function useLive<A, S, N extends Topic>(def: LiveDef<A, S, N>, arg: A | undefined): LiveState<S> {
  const client = useClient();
  const key = arg === undefined ? undefined : def.key(arg);
  const live = useMemo(
    () => (arg === undefined ? undefined : liveOf(client, def, arg)),
    // `key` stands for `arg`, which may be a new object on every render.
    [client, def, key],
  );
  useEffect(() => live?.retain(), [live]);
  return useSyncExternalStore<LiveState<S>>(live?.store.subscribe ?? none, live?.store.getState ?? (() => LOADING));
}
