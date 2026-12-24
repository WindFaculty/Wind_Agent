/**
 * Voice calls of the mock host. No audio exists here: the stream address is made
 * up and nothing listens on it. A call plays a short scripted exchange instead,
 * which shows up as `spoken` messages in the session, or in the history of the
 * assistant.
 */
import type { StreamTicket, VoiceCall, VoiceCallState, VoiceTarget } from "../../generated/types";
import type { CancelTimer } from "../clock";
import type { Handlers, MockHost } from "../server";
import { fail } from "../fail";
import { assistantOf } from "./assistant";

const STEP_MS = 800;

const EXCHANGES: [said: string, answer: string][] = [
  ["Tiến độ tới đâu rồi?", "Hai worker đang chạy, khung chat được khoảng một nửa."],
  ["Có chỗ nào cần mình quyết không?", "Có, một worker chờ bạn cho phép cài gói."],
];

interface Call {
  call: VoiceCall;
  /** The audio WebSocket of the call; it stays open while the call is paused. */
  audio: StreamTicket;
  /** How far the scripted exchange got, in half steps. */
  said: number;
  cancel?: CancelTimer;
}

interface Calls {
  active?: Call;
  paused?: Call;
  tickets: number;
}

const calls = new WeakMap<MockHost, Calls>();

function callsOf(host: MockHost): Calls {
  let state = calls.get(host);
  if (!state) calls.set(host, (state = { tickets: 0 }));
  return state;
}

const sameTarget = (a: VoiceTarget, b: VoiceTarget): boolean =>
  a.kind === "assistant" ? b.kind === "assistant" : b.kind === "session" && b.session_id === a.session_id;

function set(host: MockHost, entry: Call, state: VoiceCallState, reason?: string): void {
  entry.call.state = state;
  if (reason === undefined) delete entry.call.reason;
  else entry.call.reason = reason;
  host.bus.publish("voice", { type: "call.updated", data: entry.call });
  if (entry.call.target.kind === "assistant") {
    assistantOf(host.store).setConnected(host, state !== "ended" && state !== "paused");
  }
}

function speak(host: MockHost, entry: Call): void {
  const exchange = EXCHANGES[Math.floor(entry.said / 2)];
  if (!exchange) return;
  const answering = entry.said % 2 === 1;
  const text = exchange[answering ? 1 : 0];
  const { target } = entry.call;
  if (target.kind === "assistant") {
    assistantOf(host.store).say(host, answering ? "assistant" : "user", text, true);
  } else {
    const record = host.store.sessions.get(target.session_id);
    if (!record) return end(host, callsOf(host), entry, "Phiên đã bị xóa.");
    if (!answering && entry.said > 0) {
      // The user talks over the answer that is still playing.
      host.bus.publish(`session:${target.session_id}`, {
        type: "audio.interrupted",
        data: {},
      });
    }
    host.store.addItem(
      record,
      answering
        ? { type: "assistant_message", text, spoken: true }
        : { type: "user_message", content: [{ type: "text", text }], origin: "user", spoken: true },
    );
  }
  entry.said++;
  set(host, entry, answering ? "listening" : "speaking");
  entry.cancel = host.clock.schedule(STEP_MS, () => speak(host, entry));
}

function listen(host: MockHost, entry: Call): void {
  set(host, entry, "listening");
  entry.cancel = host.clock.schedule(STEP_MS, () => speak(host, entry));
}

function pause(host: MockHost, state: Calls): void {
  const running = state.active;
  if (!running) return;
  delete state.active;
  // Only one call waits: an older one gives up its place.
  if (state.paused) end(host, state, state.paused, "Đã có cuộc gọi khác chờ.");
  running.cancel?.();
  state.paused = running;
  set(host, running, "paused", "Bạn đang nói chuyện ở cuộc gọi khác.");
}

function end(host: MockHost, state: Calls, entry: Call, reason?: string): void {
  entry.cancel?.();
  set(host, entry, "ended", reason);
  if (state.paused === entry) delete state.paused;
  if (state.active !== entry) return;
  delete state.active;
  const waiting = state.paused;
  if (!waiting) return;
  delete state.paused;
  state.active = waiting;
  listen(host, waiting);
}

function ticket(host: MockHost, state: Calls): StreamTicket {
  return {
    url: `ws://127.0.0.1:0/?token=mock-${++state.tickets}`,
    expires_ms: host.store.now() + 30_000,
  };
}

export const voiceHandlers = {
  "voice.call.start": ({ target }, { host }) => {
    if (target.kind === "session" && !host.store.sessions.has(target.session_id)) {
      fail("not_found", "Không tìm thấy phiên trò chuyện.");
    }
    const state = callsOf(host);
    if (state.active && sameTarget(state.active.call.target, target)) {
      return { call: state.active.call, audio: state.active.audio };
    }
    // Calling the one that waits takes it up again instead of starting a new call.
    let entry = state.paused && sameTarget(state.paused.call.target, target) ? state.paused : undefined;
    if (entry) delete state.paused;
    pause(host, state);
    if (entry) {
      // Calling again while it waits opens a new WebSocket for the paused call.
      entry.audio = ticket(host, state);
      state.active = entry;
      listen(host, entry);
    } else {
      entry = {
        audio: ticket(host, state),
        said: 0,
        call: {
          call_id: host.store.id("vc"),
          target,
          state: "connecting",
          started_ms: host.store.now(),
        },
      };
      state.active = entry;
      set(host, entry, "connecting");
      const started = entry;
      entry.cancel = host.clock.schedule(200, () => listen(host, started));
    }
    return { call: entry.call, audio: entry.audio };
  },
  "voice.call.stop": ({ call_id }, { host }) => {
    const state = callsOf(host);
    const entry = [state.active, state.paused].find((known) => known?.call.call_id === call_id);
    if (entry) end(host, state, entry);
    return {};
  },
  "voice.call.get": (_, { host }) => {
    const { active, paused } = callsOf(host);
    return {
      ...(active && { active: active.call }),
      ...(paused && { paused: paused.call }),
      watermark: host.bus.watermark("voice"),
    };
  },
} satisfies Handlers;
