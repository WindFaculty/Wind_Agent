import { useEffect, useRef } from "react";
import { create } from "zustand";
import { persist } from "zustand/middleware";
import { defineLive, updateLive, useClient, useLive, type Client, type VoiceTarget } from "@/shared/api";
import { audioDevices } from "@/shared/audio/devices";
import { useAction } from "@/shared/lib/useAction";
import { CallAudio } from "./audio";
import { applyCall, sameTarget, type Calls } from "./model";

export { callPartner, callWords, type Calls } from "./model";

export const callLive = defineLive<null, Calls, "voice">({
  key: () => "",
  topic: () => "voice",
  load: async (client) => {
    const { watermark, ...data } = await client.voice.call.get();
    return { data, watermark };
  },
  apply: (calls, event) => applyCall(calls, event.data),
});

const NONE: Calls = {};
export function useCalls(): Calls {
  const client = useClient();
  const state = useLive(callLive, client.supports("voice.call.get") ? null : undefined);
  return state.status === "ready" ? state.data : NONE;
}

const audio = new CallAudio(audioDevices);

interface Microphone {
  /** The one Windows prefers when none was picked. */
  deviceId: string | undefined;
  muted: boolean;
  pick(deviceId: string | undefined): void;
  mute(muted: boolean): void;
}
export const useMicrophone = create<Microphone>()(
  persist(
    (set) => ({
      deviceId: undefined,
      muted: false,
      pick: (deviceId) => set({ deviceId }),
      mute: (muted) => {
        audio.mute(muted);
        set({ muted });
      },
    }),
    { name: "microphone", partialize: ({ deviceId }) => ({ deviceId }) },
  ),
);

async function startCall(client: Client, target: VoiceTarget): Promise<void> {
  await audio.open(useMicrophone.getState().deviceId);
  try {
    const { call, audio: ticket } = await client.voice.call.start({ target });
    audio.join(call.call_id, ticket.url);
    updateLive(client, callLive, null, (calls) => (calls.active ? calls : applyCall(calls, call)));
  } catch (error) {
    const { active, paused } = await client.voice.call.get().catch((): Calls => NONE);
    audio.follow({ ...(active && { active }), ...(paused && { paused }) });
    throw error;
  }
}

/** How many times the user spoke over the partner of a call. */
export const interruptionLive = defineLive<VoiceTarget, number, "assistant" | `session:${string}`>({
  key: (target) => (target.kind === "session" ? target.session_id : target.kind),
  topic: (target) => (target.kind === "session" ? `session:${target.session_id}` : "assistant"),
  load: async (client, target) => {
    const { watermark } =
      target.kind === "session"
        ? await client.session.get({ session_id: target.session_id, limit: 1 })
        : await client.assistant.status();
    return { data: 0, watermark };
  },
  apply: (count, event) => (event.type === "audio.interrupted" ? count + 1 : count),
});

/** Keeps the sound in step with the calls. Used once, by the shell. */
export function useCallAudio(): void {
  const client = useClient();
  const calls = useCalls();
  const spokenOver = useLive(interruptionLive, calls.active?.target);
  const interruptions = spokenOver.status === "ready" ? spokenOver.data : 0;
  const joined = useRef(false);
  useEffect(() => {
    audio.follow(calls);
    // A call that was running before the window was loaded again needs a new line.
    if (!joined.current && calls.active) startCall(client, calls.active.target).catch(() => {});
    joined.current ||= calls !== NONE;
  }, [client, calls]);
  useEffect(() => audio.flush(), [interruptions]);
}

/** The call with one partner, and what a button for it needs. */
export function useCall(target: VoiceTarget | undefined) {
  const client = useClient();
  const { active, paused } = useCalls();
  const { busy, problem, act } = useAction();
  const { muted, mute } = useMicrophone();
  const call = [active, paused].find((known) => known && target && sameTarget(known.target, target));
  return {
    available: client.supports("voice.call.start"),
    call,
    /** Someone else holds the microphone. */
    other: active && active !== call ? active : undefined,
    busy,
    problem,
    muted,
    mute,
    start: (partner = target) =>
      act(async () => {
        if (!partner) return;
        // A microphone turned off stays off while any call goes on.
        if (!active && !paused) mute(false);
        await startCall(client, partner);
      }),
    stop: () => act(async () => call && client.voice.call.stop({ call_id: call.call_id })),
  };
}
