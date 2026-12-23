import { TOPICS, type EventOf, type Topic } from "../generated/methods";
import type { TopicRequest, TopicSubscribed, Watermark } from "../generated/types";
import type { EventFrame } from "../transport";
import { invalid } from "./fail";

interface TopicLog {
  seq: number;
  frames: EventFrame[];
}

export type Sink = (frame: EventFrame) => void;

/** `session:<id>` for a keyed family, the bare name otherwise. */
function isTopic(topic: string): boolean {
  const colon = topic.indexOf(":");
  const name = colon < 0 ? topic : topic.slice(0, colon);
  if (!Object.hasOwn(TOPICS, name)) return false;
  const { keyed } = TOPICS[name as keyof typeof TOPICS];
  return keyed ? colon >= 0 && colon < topic.length - 1 : colon < 0;
}

/** Per topic log with a bounded replay window. */
export class EventBus {
  /** Told about every event but the overview, which is derived from them. */
  onChange: () => void = () => {};
  private logs = new Map<string, TopicLog>();
  private sinks = new Map<object, { topics: Set<string>; send: Sink }>();

  constructor(
    public epoch: string,
    private readonly capacity: number,
  ) {}

  publish<N extends Topic>(topic: N, event: EventOf<N>): void {
    const log = this.log(topic);
    // Copied now: the objects behind `data` keep changing afterwards.
    const { type, data } = JSON.parse(JSON.stringify(event)) as { type: string; data: unknown };
    const frame: EventFrame = { topic, epoch: this.epoch, seq: ++log.seq, type, data };
    log.frames.push(frame);
    if (log.frames.length > this.capacity) log.frames.shift();
    for (const sink of this.sinks.values()) if (sink.topics.has(topic)) sink.send(frame);
    if (topic !== "overview") this.onChange();
  }

  watermark(topic: Topic): Watermark {
    return { epoch: this.epoch, seq: this.logs.get(topic)?.seq ?? 0 };
  }

  /**
   * Registers the topics and returns what to answer. `replay` sends the missed
   * events and must run after the answer is queued.
   */
  subscribe(
    owner: object,
    send: Sink,
    requests: TopicRequest[],
  ): { topics: TopicSubscribed[]; replay: () => void } {
    const bad = requests.findIndex((request) => !isTopic(request.topic));
    if (bad >= 0) invalid(`topics[${bad}].topic`, "Topic không tồn tại.");
    let sink = this.sinks.get(owner);
    if (!sink) this.sinks.set(owner, (sink = { topics: new Set(), send }));
    const missed: EventFrame[] = [];
    const topics = requests.map(({ topic, since }) => {
      sink.topics.add(topic);
      const log = this.log(topic);
      const oldest = log.seq - log.frames.length;
      const lost =
        since !== undefined &&
        (since.epoch !== this.epoch || since.seq < oldest || since.seq > log.seq);
      if (since && !lost) missed.push(...log.frames.filter((frame) => frame.seq > since.seq));
      // The position the events that follow continue from.
      const seq = since && !lost ? since.seq : log.seq;
      return { topic, resync_required: lost, watermark: { epoch: this.epoch, seq } };
    });
    return { topics, replay: () => missed.forEach(send) };
  }

  unsubscribe(owner: object, topics: string[]): void {
    for (const topic of topics) this.sinks.get(owner)?.topics.delete(topic);
  }

  drop(owner: object): void {
    this.sinks.delete(owner);
  }

  /** Forgets the history, as a restarted host does. */
  reset(epoch: string): void {
    this.epoch = epoch;
    this.logs.clear();
    this.sinks.clear();
  }

  private log(topic: string): TopicLog {
    let log = this.logs.get(topic);
    if (!log) this.logs.set(topic, (log = { seq: 0, frames: [] }));
    return log;
  }
}
