import { ApiError, ConnectionLost, isApiError } from "./errors";
import type { EventOf, MethodTypes, Topic } from "./generated/methods";
import type { TopicSubscribed, Watermark } from "./generated/types";
import type { EventFrame } from "./transport";

/** An event of a topic as handed to the handler. */
export type TopicEvent<N extends Topic> = N extends Topic
  ? EventOf<N> & { topic: N; epoch: string; seq: number }
  : never;

export interface TopicSpec {
  topic: Topic;
  /** Watermark of the snapshot on screen. Without it, only new events arrive. */
  since?: Watermark;
}

export interface SubscribeOptions<N extends Topic> {
  /** Events were lost: reload the snapshot of the topic and return its watermark. */
  onResync(topic: N): Watermark | Promise<Watermark>;
  /** The host refused to resume the topic after it had been subscribed. */
  onError?(topic: N, error: ApiError): void;
}

export interface Subscription {
  close(): Promise<void>;
}

export interface EventApi {
  subscribe<const R extends readonly TopicSpec[]>(
    topics: R,
    handler: (event: TopicEvent<R[number]["topic"]>) => void,
    options: SubscribeOptions<R[number]["topic"]>,
  ): Promise<Subscription>;
}

/** What the hub needs from the connection. */
export interface Link {
  /** `params` is read when the call is sent, `onResult` runs before any later message. */
  request<M extends "event.subscribe" | "event.unsubscribe">(
    method: M,
    params: () => MethodTypes[M]["params"],
    onResult?: (result: MethodTypes[M]["result"]) => void,
  ): Promise<void>;
  /** Fails when the client is neither connected nor on its way to be. */
  assertOpen(): void;
  isConnected(): boolean;
  /** Waits longer after each attempt. Resolves early when the client closes. */
  backoff(attempt: number): Promise<void>;
  /** Runs code of the application without letting it break the client. */
  guard(run: () => void): void;
}

export interface Watcher {
  event(frame: EventFrame): void;
  /** Without a watermark the topic continues from whatever the host sends next. */
  resync(topic: Topic): Watermark | undefined | Promise<Watermark | undefined>;
  error(topic: Topic, error: ApiError): void;
  /** The host has (again) accepted the topic. */
  live?(): void;
  closed?(): void;
}

interface Listener {
  readonly watcher: Watcher;
  position: Watermark | undefined;
  /** Holds what arrives while the snapshot is reloaded. */
  buffer: EventFrame[] | undefined;
  closed: boolean;
}

interface TopicState {
  readonly name: Topic;
  readonly listeners: Set<Listener>;
  /** Last position the host has sent, or has promised to continue from. */
  received: Watermark | undefined;
  live: boolean;
  pending: Promise<void> | undefined;
}

/** `true` when events after `position` were already sent and will not come again. */
function behind(position: Watermark, head: Watermark): boolean {
  return position.epoch !== head.epoch || position.seq < head.seq;
}

export class EventHub {
  private readonly topics = new Map<Topic, TopicState>();

  constructor(private readonly link: Link) {}

  async watch(specs: readonly TopicSpec[], watcher: Watcher): Promise<Subscription> {
    this.link.assertOpen();
    const joined: [TopicState, Listener][] = [];
    for (const spec of specs) {
      if (joined.some(([state]) => state.name === spec.topic)) continue;
      const state = this.topics.get(spec.topic) ?? {
        name: spec.topic,
        listeners: new Set<Listener>(),
        received: undefined,
        live: false,
        pending: undefined,
      };
      this.topics.set(spec.topic, state);
      const listener: Listener = {
        watcher,
        position: spec.since ?? state.received,
        buffer: undefined,
        closed: false,
      };
      state.listeners.add(listener);
      joined.push([state, listener]);
      if (spec.since && state.received && behind(spec.since, state.received)) {
        this.resync(state, listener);
      }
    }

    const close = (): Promise<void> =>
      this.unsubscribe(joined.filter(([state, listener]) => this.remove(state, listener)));

    try {
      const wasLive = joined.filter(([state]) => state.live);
      await this.register(joined.map(([state]) => state));
      // Topics registered just now announced themselves in `answered`.
      for (const [, listener] of wasLive) this.announce(listener);
    } catch (error) {
      await close();
      throw error;
    }
    return { close };
  }

  /** Returns `true` when the host should stop sending the topic. */
  private remove(state: TopicState, listener: Listener): boolean {
    if (listener.closed) return false;
    listener.closed = true;
    state.listeners.delete(listener);
    if (state.listeners.size > 0 || this.topics.get(state.name) !== state) return false;
    this.topics.delete(state.name);
    return state.live || state.pending !== undefined;
  }

  private async unsubscribe(dropped: readonly [TopicState, Listener][]): Promise<void> {
    // A lost connection already made the host forget the topics.
    if (dropped.length === 0 || !this.link.isConnected()) return;
    await this.link
      .request("event.unsubscribe", () => ({ topics: dropped.map(([state]) => state.name) }))
      .catch(() => undefined);
  }

  dispatch(frame: EventFrame): void {
    // The wire sends the topic as a plain string; only subscribed names are found.
    const state = this.topics.get(frame.topic as Topic);
    if (!state) return;
    const head = state.received;
    if (!head || head.epoch !== frame.epoch || frame.seq > head.seq) {
      state.received = { epoch: frame.epoch, seq: frame.seq };
    }
    for (const listener of Array.from(state.listeners)) this.accept(state, listener, frame);
  }

  disconnected(): void {
    for (const state of this.topics.values()) state.live = false;
  }

  /** Subscribes again, from the last delivered event of each topic. */
  reconnected(): void {
    const lost = [...this.topics.values()].filter(
      // A topic whose listeners all reload their snapshot is subscribed by the reload.
      (state) => !state.pending && [...state.listeners].some((listener) => !listener.buffer),
    );
    if (lost.length > 0) void this.restore(lost);
  }

  close(): void {
    const states = [...this.topics.values()];
    this.topics.clear();
    for (const state of states) {
      for (const listener of state.listeners) {
        listener.closed = true;
        this.link.guard(() => listener.watcher.closed?.());
      }
    }
  }

  private async restore(states: TopicState[]): Promise<void> {
    let wanted = states;
    for (let attempt = 0; wanted.length > 0; attempt += 1) {
      try {
        await this.register(wanted);
        return;
      } catch (error) {
        if (!isApiError(error)) throw error;
        wanted = wanted.filter((state) => this.topics.get(state.name) === state);
        for (const state of wanted) {
          for (const listener of state.listeners) {
            this.link.guard(() => listener.watcher.error(state.name, error));
          }
        }
        if (!error.retryable) return;
        await this.link.backoff(attempt);
        wanted = wanted.filter((state) => this.topics.get(state.name) === state && !state.live);
      }
    }
  }

  /** Makes the host send these topics, sharing one request per topic. */
  private async register(states: TopicState[]): Promise<void> {
    const fresh = states.filter((state) => !state.live && !state.pending);
    if (fresh.length > 0) {
      const request = this.subscribeUntilAnswered(fresh).finally(() => {
        for (const state of fresh) state.pending = undefined;
      });
      for (const state of fresh) state.pending = request;
    }
    await Promise.all(states.map((state) => state.pending));
  }

  private async subscribeUntilAnswered(states: TopicState[]): Promise<void> {
    for (;;) {
      let bare = new Set<Topic>();
      try {
        await this.link.request(
          "event.subscribe",
          () => {
            bare = new Set();
            const topics = states
              .filter((state) => this.topics.get(state.name) === state)
              .map((state) => {
                const since = this.resumePoint(state);
                if (!since) {
                  bare.add(state.name);
                  return { topic: state.name };
                }
                state.received ??= since;
                return { topic: state.name, since };
              });
            return { topics };
          },
          (result) => {
            for (const answer of result.topics) this.answered(states, answer, bare);
          },
        );
        return;
      } catch (error) {
        if (!(error instanceof ConnectionLost)) throw error;
      }
    }
  }

  /** The oldest position any listener still needs. */
  private resumePoint(state: TopicState): Watermark | undefined {
    let oldest: Watermark | undefined;
    for (const { position, buffer } of state.listeners) {
      if (buffer || !position) continue;
      if (!oldest || (position.epoch === oldest.epoch && position.seq < oldest.seq)) {
        oldest = position;
      }
    }
    return oldest;
  }

  private answered(states: TopicState[], answer: TopicSubscribed, bare: Set<Topic>): void {
    const state = states.find((candidate) => candidate.name === answer.topic);
    if (!state || this.topics.get(state.name) !== state) return;
    state.live = true;
    state.received ??= answer.watermark;
    for (const listener of Array.from(state.listeners)) {
      if (listener.buffer) continue;
      const position = listener.position;
      if (!position) {
        listener.position = answer.watermark;
      } else if (
        answer.resync_required ||
        position.epoch !== answer.watermark.epoch ||
        // Without `since` nothing is replayed, so a listener that joined late has a hole.
        (bare.has(state.name) && position.seq < answer.watermark.seq)
      ) {
        this.resync(state, listener);
        continue;
      }
      this.announce(listener);
    }
  }

  private announce(listener: Listener): void {
    if (!listener.closed && !listener.buffer) this.link.guard(() => listener.watcher.live?.());
  }

  private accept(state: TopicState, listener: Listener, frame: EventFrame): void {
    if (listener.closed) return;
    if (listener.buffer) {
      listener.buffer.push(frame);
      return;
    }
    const position = listener.position;
    if (position) {
      if (position.epoch === frame.epoch && frame.seq <= position.seq) return;
      if (position.epoch !== frame.epoch || frame.seq > position.seq + 1) {
        this.resync(state, listener, frame);
        return;
      }
    }
    listener.position = { epoch: frame.epoch, seq: frame.seq };
    this.link.guard(() => listener.watcher.event(frame));
  }

  private resync(state: TopicState, listener: Listener, trigger?: EventFrame): void {
    listener.buffer = trigger ? [trigger] : [];
    void this.reload(state, listener);
  }

  private async reload(state: TopicState, listener: Listener): Promise<void> {
    const name = state.name;
    for (let attempt = 0; !listener.closed; attempt += 1) {
      if (attempt > 0) await this.link.backoff(attempt - 1);
      if (listener.closed) return;
      try {
        const since = await listener.watcher.resync(name);
        if (listener.closed) return;
        let answer: TopicSubscribed | undefined;
        await this.link.request(
          "event.subscribe",
          () => ({ topics: [since ? { topic: name, since } : { topic: name }] }),
          (result) => {
            answer = result.topics.find((candidate) => candidate.topic === name);
            if (!answer) return;
            state.live = true;
            const stale =
              answer.resync_required || (since && since.epoch !== answer.watermark.epoch);
            // Drained here, before the next message can overtake the buffered ones.
            if (!stale) this.drain(state, listener, since);
          },
        );
        if (!listener.buffer) {
          this.announce(listener);
          return;
        }
      } catch (error) {
        if (listener.closed) return;
        if (error instanceof ConnectionLost) {
          attempt -= 1;
        } else {
          this.link.guard(() => {
            if (isApiError(error)) listener.watcher.error(name, error);
            else throw error;
          });
          if (isApiError(error) && !error.retryable) {
            // It cannot continue without a gap, so it ends here.
            if (this.remove(state, listener)) await this.unsubscribe([[state, listener]]);
            return;
          }
        }
      }
    }
  }

  private drain(state: TopicState, listener: Listener, since: Watermark | undefined): void {
    let frames = listener.buffer ?? [];
    listener.buffer = undefined;
    listener.position = since;
    if (since) {
      // Frames of an older epoch that precede the new one belong to the lost history.
      const last = frames.map((frame) => frame.epoch).lastIndexOf(since.epoch);
      frames = frames
        .filter((frame, index) => frame.epoch === since.epoch || index > last)
        // A replay may arrive after live events that it precedes.
        .sort((a, b) => (a.epoch === b.epoch ? a.seq - b.seq : 0));
    }
    for (const frame of frames) this.accept(state, listener, frame);
  }
}
