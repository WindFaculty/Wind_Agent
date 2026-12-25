import { expect, test } from "bun:test";
import {
  DisplayClaims,
  LiveDisplay,
  PREPARING_RETRY_MS,
  type DisplayApi,
  type LiveDisplayOptions,
  type LiveState,
  type RfbClient,
  type Schedule,
} from "./liveDisplay";

class FakeClock {
  now = 0;
  readonly delays: number[] = [];
  private nextId = 1;
  private tasks = new Map<number, { at: number; run: () => void }>();

  readonly schedule: Schedule = (run, delayMs) => {
    const id = this.nextId++;
    this.delays.push(delayMs);
    this.tasks.set(id, { at: this.now + delayMs, run });
    return () => void this.tasks.delete(id);
  };

  get pending(): number {
    return this.tasks.size;
  }

  private popDue(end: number) {
    let pick: [number, { at: number; run: () => void }] | undefined;
    for (const entry of this.tasks) {
      if (entry[1].at <= end && (!pick || entry[1].at < pick[1].at)) pick = entry;
    }
    if (!pick) return undefined;
    this.tasks.delete(pick[0]);
    return pick[1];
  }

  advance(ms: number): void {
    const end = this.now + ms;
    for (let task = this.popDue(end); task; task = this.popDue(end)) {
      this.now = task.at;
      task.run();
    }
    this.now = end;
  }
}

class FakeRfb implements RfbClient {
  background = "";
  clipViewport = true;
  focusOnClick = true;
  resizeSession = true;
  scaleViewport = false;
  disconnected = false;
  readonly events: string[] = [];
  readonly subscribed: string[] = [];
  private _viewOnly = false;
  private readonly listeners = new Map<string, Set<(event: unknown) => void>>();

  constructor(
    readonly target: HTMLElement,
    readonly url: string,
  ) {}

  get viewOnly(): boolean {
    return this._viewOnly;
  }
  set viewOnly(value: boolean) {
    this._viewOnly = value;
    this.events.push(`viewOnly:${value}`);
  }
  disconnect(): void {
    this.disconnected = true;
    this.events.push("disconnect()");
  }
  addEventListener(type: string, listener: (event: unknown) => void): void {
    this.subscribed.push(type);
    this.events.push(`on:${type}`);
    const set = this.listeners.get(type) ?? new Set();
    set.add(listener);
    this.listeners.set(type, set);
  }
  removeEventListener(type: string, listener: (event: unknown) => void): void {
    this.listeners.get(type)?.delete(listener);
  }
  emit(type: string, event: unknown = {}): void {
    for (const listener of new Set(this.listeners.get(type))) listener(event);
  }
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

const flush = () => Promise.resolve().then(() => Promise.resolve()).then(() => Promise.resolve());
const dummyTarget = {} as HTMLElement;

function harness(overrides: Partial<DisplayApi> = {}, options: Partial<LiveDisplayOptions> = {}) {
  const clock = new FakeClock();
  const instances: FakeRfb[] = [];
  const states: LiveState[] = [];
  let opens = 0;
  let tickets = 0;
  let closes = 0;
  let loads = 0;

  class RecordingRfb extends FakeRfb {
    constructor(target: HTMLElement, url: string) {
      super(target, url);
      instances.push(this);
    }
  }

  const api: DisplayApi = {
    open: () => {
      opens += 1;
      return Promise.resolve({ stream: { url: `ws://127.0.0.1:4100/?token=open-${opens}` } });
    },
    ticket: () => {
      tickets += 1;
      return Promise.resolve({ url: `ws://127.0.0.1:4100/?token=ticket-${tickets}` });
    },
    close: () => {
      closes += 1;
      return Promise.resolve();
    },
    ...overrides,
  };

  const display = new LiveDisplay({
    target: dummyTarget,
    api,
    onState: (state) => states.push(state),
    loadRfb: () => {
      loads += 1;
      return Promise.resolve({ default: RecordingRfb });
    },
    retryDelayMs: 1000,
    maxRetryDelayMs: 4000,
    schedule: clock.schedule,
    ...options,
  });

  return { clock, display, instances, states, counts: () => ({ opens, tickets, closes, loads }) };
}

test("connects, reconnects with backoff using a new ticket, and resets delay after connecting", async () => {
  const { clock, display, instances, states, counts } = harness();
  await display.start();
  expect(instances[0]?.url).toBe("ws://127.0.0.1:4100/?token=open-1");

  instances[0]?.emit("connect");
  expect(states.at(-1)).toEqual({ phase: "connected" });

  instances[0]?.emit("disconnect");
  expect(states.at(-1)?.phase).toBe("reconnecting");
  expect(clock.delays).toEqual([1000]);

  clock.advance(1000);
  await flush();
  expect(instances[1]?.url).toBe("ws://127.0.0.1:4100/?token=ticket-1");

  instances[1]?.emit("disconnect");
  expect(clock.delays).toEqual([1000, 2000]);

  clock.advance(2000);
  await flush();
  expect(instances[2]?.url).toBe("ws://127.0.0.1:4100/?token=ticket-2");

  instances[2]?.emit("connect");
  instances[2]?.emit("disconnect");
  expect(clock.delays).toEqual([1000, 2000, 1000]);

  display.stop();
  expect(counts()).toEqual({ opens: 1, tickets: 2, closes: 1, loads: 1 });
});

test("stopping while waiting to reconnect cancels the timer and never opens another viewer", async () => {
  const { clock, display, instances, states, counts } = harness();
  await display.start();
  instances[0]?.emit("connect");
  instances[0]?.emit("disconnect");
  expect(clock.pending).toBe(1);

  display.stop();
  expect(clock.pending).toBe(0);
  expect(states.at(-1)?.phase).toBe("closed");

  clock.advance(10_000);
  await flush();
  expect(instances).toHaveLength(1);
  expect(counts()).toEqual({ opens: 1, tickets: 0, closes: 1, loads: 1 });
});

test("compensates with close when open resolves after stop", async () => {
  const openGate = deferred<{ stream: { url: string } }>();
  let closes = 0;
  const { display, instances, counts } = harness({
    open: () => openGate.promise,
    close: () => {
      closes += 1;
      return Promise.resolve();
    },
  });

  const starting = display.start();
  display.stop();
  expect(closes).toBe(0);

  openGate.resolve({ stream: { url: "ws://127.0.0.1:4100/?token=late" } });
  await starting;
  expect(closes).toBe(1);
  expect(instances).toHaveLength(0);
  expect(counts().loads).toBe(0);
});

test("always enforces viewOnly before connecting, scales without resizing guest, and never hooks clipboard", async () => {
  const { clock, display, instances } = harness();
  await display.start();
  const assertReadOnly = (rfb: FakeRfb | undefined) => {
    expect(rfb).toBeDefined();
    if (!rfb) return;
    expect(rfb.viewOnly).toBe(true);
    expect(rfb.focusOnClick).toBe(false);
    expect(rfb.scaleViewport).toBe(true);
    expect(rfb.resizeSession).toBe(false);
    expect(rfb.clipViewport).toBe(false);
    expect(rfb.events.indexOf("viewOnly:true")).toBeLessThan(rfb.events.indexOf("on:connect"));
    expect(rfb.subscribed).not.toContain("clipboard");
  };

  assertReadOnly(instances[0]);
  instances[0]?.emit("connect");
  instances[0]?.emit("disconnect");
  clock.advance(1000);
  await flush();
  assertReadOnly(instances[1]);
  display.stop();
});

test("reports the failure reason when open rejects", async () => {
  const { display, instances, states, counts } = harness({
    open: () => Promise.reject(new Error("Máy ảo chưa bật chế độ đồ họa.")),
  });
  await display.start();
  expect(states).toEqual([
    { phase: "connecting" },
    { phase: "error", error: "Máy ảo chưa bật chế độ đồ họa." },
  ]);
  expect(instances).toHaveLength(0);
  expect(counts().closes).toBe(0);
});

test("while the machine prepares its screen, opens again until it is ready", async () => {
  const building = new Error("building");
  let tries = 0;
  const { display, clock, instances, states } = harness(
    {
      open: () => (++tries < 3 ? Promise.reject(building) : Promise.resolve({ stream: { url: "ws://ready" } })),
    },
    { isPreparing: (error) => error === building },
  );
  await display.start();
  clock.advance(PREPARING_RETRY_MS);
  await flush();
  expect(states.map((state) => state.phase)).toEqual(["connecting", "preparing", "preparing"]);
  clock.advance(PREPARING_RETRY_MS);
  await flush();
  expect(instances[0]?.url).toBe("ws://ready");
  display.stop();

  const left = harness({ open: () => Promise.reject(building) }, { isPreparing: () => true });
  await left.display.start();
  left.display.stop();
  expect(left.clock.pending).toBe(0);
});

test("opens the screen anew when the host has closed it, and reports why when that fails", async () => {
  const closed = () => Promise.reject(new Error("Màn hình máy ảo chưa mở."));
  const reopened = harness({ ticket: closed });
  await reopened.display.start();
  reopened.instances[0]?.emit("connect");
  reopened.instances[0]?.emit("disconnect");
  reopened.clock.advance(1000);
  await flush();
  await flush();
  expect(reopened.instances[1]?.url).toContain("token=open-2");
  expect(reopened.states.some((state) => state.phase === "error")).toBe(false);
  reopened.display.stop();
  expect(reopened.counts().closes).toBe(1);

  let opens = 0;
  const off = harness({
    ticket: closed,
    open: () => (++opens === 1 ? Promise.resolve({ stream: { url: "ws://one" } }) : Promise.reject(new Error("Máy đang tắt."))),
  });
  await off.display.start();
  off.instances[0]?.emit("connect");
  off.instances[0]?.emit("disconnect");
  off.clock.advance(1000);
  await flush();
  await flush();
  expect(off.states.at(-1)).toEqual({ phase: "error", error: "Máy đang tắt." });
  expect(off.clock.pending).toBe(0);
});

test("closes host on security failure, and connects no more when stopped during ticket", async () => {
  const failedSecurity = harness();
  await failedSecurity.display.start();
  failedSecurity.instances[0]?.emit("securityfailure", { detail: { reason: "Vé đã hết hạn." } });
  expect(failedSecurity.states.at(-1)).toEqual({ phase: "error", error: "Vé đã hết hạn." });
  expect(failedSecurity.instances[0]?.disconnected).toBe(true);
  expect(failedSecurity.counts().closes).toBe(1);

  const askedPassword = harness();
  await askedPassword.display.start();
  askedPassword.instances[0]?.emit("credentialsrequired", { detail: { types: ["password"] } });
  expect(askedPassword.states.at(-1)?.phase).toBe("error");
  expect(askedPassword.instances[0]?.disconnected).toBe(true);
  expect(askedPassword.counts().closes).toBe(1);

  const ticketGate = deferred<{ url: string }>();
  const stoppedMidTicket = harness({ ticket: () => ticketGate.promise });
  await stoppedMidTicket.display.start();
  stoppedMidTicket.instances[0]?.emit("connect");
  stoppedMidTicket.instances[0]?.emit("disconnect");
  stoppedMidTicket.clock.advance(1000);
  stoppedMidTicket.display.stop();
  ticketGate.resolve({ url: "ws://127.0.0.1:4100/?token=stale" });
  await flush();
  expect(stoppedMidTicket.instances).toHaveLength(1);
});

test("DisplayClaims prevents an old mount from closing a VM that a newer mount reopened", () => {
  const claims = new DisplayClaims();
  const first = claims.claim("vm-1");
  expect(claims.superseded("vm-1", first)).toBe(false);
  claims.release("vm-1", first);
  expect(claims.superseded("vm-1", first)).toBe(false);

  const second = claims.claim("vm-1");
  expect(claims.superseded("vm-1", first)).toBe(true);
  claims.release("vm-1", first);
  expect(claims.superseded("vm-1", second)).toBe(false);
});
