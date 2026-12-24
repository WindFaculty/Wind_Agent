import { expect, test } from "bun:test";
import type { VoiceCall } from "@/shared/api";
import type { AudioDevices } from "@/shared/audio/devices";
import { liveOf } from "@/shared/api/live";
import { MOCK_WORKSPACE_ID } from "@/shared/api/mock";
import { setup } from "@/shared/api/mock-session";
import { callLive, interruptionLive } from ".";
import { CallAudio } from "./audio";
import { applyCall, type Calls } from "./model";

const call = (call_id: string, state: VoiceCall["state"] = "listening"): VoiceCall => ({
  call_id,
  state,
  started_ms: 0,
  target: { kind: "assistant" },
});

/** Devices that write down what reaches them. */
function fake() {
  const log: string[] = [];
  let speak = (_chunk: ArrayBuffer) => {};
  const hear = new Map<string, (chunk: ArrayBuffer) => void>();
  const devices: AudioDevices = {
    microphone: (_id, onChunk) => {
      speak = onChunk;
      log.push("micro mở");
      return Promise.resolve({ close: () => log.push("micro đóng") });
    },
    line: (url, onChunk) => {
      hear.set(url, onChunk);
      return { send: () => log.push(`gửi ${url}`), close: () => log.push(`đóng ${url}`) };
    },
    speaker: () => ({ play: () => log.push("phát"), flush: () => log.push("bỏ tiếng"), close() {} }),
  };
  const chunk = new ArrayBuffer(2);
  const taken = () => log.splice(0);
  return { audio: new CallAudio(() => devices), talk: () => speak(chunk), answer: (url: string) => hear.get(url)?.(chunk), taken };
}

test("only the active call hears the microphone, and nobody while it is off", async () => {
  const { audio, talk, answer, taken } = fake();
  await audio.open();
  audio.join("a", "A");
  audio.follow({ active: call("a") });
  talk();
  answer("A");
  expect(taken()).toEqual(["micro mở", "gửi A", "phát"]);

  audio.mute(true);
  talk();
  expect(taken()).toEqual([]);
  audio.mute(false);

  audio.join("b", "B");
  audio.follow({ active: call("b"), paused: call("a", "paused") });
  talk();
  answer("A");
  expect(taken()).toEqual(["gửi B"]);

  audio.follow({ active: call("a") });
  talk();
  expect(taken()).toEqual(["bỏ tiếng", "đóng B", "gửi A"]);
});

test("the microphone is given back when the last call ends", async () => {
  const { audio, talk, taken } = fake();
  await audio.open();
  audio.join("a", "A");
  audio.follow({ active: call("a") });
  audio.follow({});
  taken();
  talk();
  expect(taken()).toEqual([]);
  await audio.open();
  expect(taken()).toEqual(["micro mở"]);
});

test("a call moves between running, waiting and gone", () => {
  const first: Calls = applyCall({}, call("a"));
  const both = applyCall(applyCall(first, call("a", "paused")), call("b"));
  expect(both).toMatchObject({ active: { call_id: "b" }, paused: { call_id: "a" } });
  const back = applyCall(applyCall(both, call("b", "ended")), call("a"));
  expect(back).toEqual({ active: call("a") });
});

// Skipped until the host takes calls with a conversation; now it only takes the assistant.
test.skip("calling the assistant pauses the agent's call, which goes on afterwards", async () => {
  const { client, run, settle } = await setup("chat");
  const { items } = await settle(client.session.list({ workspace_id: MOCK_WORKSPACE_ID }));
  const session_id = items[0]?.session_id ?? "";
  const live = liveOf(client, callLive, null);
  live.retain();
  await run(300);
  const calls = () => {
    const state = live.store.getState();
    return state.status === "ready" ? state.data : {};
  };
  await settle(client.voice.call.start({ target: { kind: "session", session_id } }));
  const { call: second } = await settle(client.voice.call.start({ target: { kind: "assistant" } }));
  await run(300);
  expect(calls()).toMatchObject({ active: { target: { kind: "assistant" } }, paused: { target: { session_id } } });
  await settle(client.voice.call.stop({ call_id: second.call_id }));
  await run(300);
  expect(calls().active?.target).toEqual({ kind: "session", session_id });
  expect(calls().paused).toBeUndefined();
});

test.skip("speaking over the agent is noticed in a call with a conversation", async () => {
  const { client, run, settle } = await setup("chat");
  const { items } = await settle(client.session.list({ workspace_id: MOCK_WORKSPACE_ID }));
  const target = { kind: "session" as const, session_id: items[0]?.session_id ?? "" };
  const live = liveOf(client, interruptionLive, target);
  live.retain();
  await run(300);
  expect(live.store.getState()).toMatchObject({ status: "ready", data: 0 });
  await settle(client.voice.call.start({ target }));
  await run(20_000);
  const state = live.store.getState();
  expect(state.status === "ready" && state.data > 0).toBe(true);
});
