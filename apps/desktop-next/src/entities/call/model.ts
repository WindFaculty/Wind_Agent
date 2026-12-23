import type { VoiceCall, VoiceTarget } from "@/shared/api";

/** The host lets one call hold the microphone, and one more wait for it. */
export interface Calls {
  active?: VoiceCall;
  paused?: VoiceCall;
}

export const sameTarget = (a: VoiceTarget, b: VoiceTarget): boolean =>
  a.kind === "session" ? b.kind === "session" && a.session_id === b.session_id : b.kind === "assistant";

export function applyCall(calls: Calls, call: VoiceCall): Calls {
  const others = Object.entries(calls).filter(([, known]) => (known as VoiceCall).call_id !== call.call_id);
  const rest: Calls = Object.fromEntries(others);
  if (call.state === "ended") return rest;
  return call.state === "paused" ? { ...rest, paused: call } : { ...rest, active: call };
}

export const callPartner = ({ target }: VoiceCall): string => (target.kind === "assistant" ? "Trợ lý ảo" : "Agent chính");

export const callWords = (call: VoiceCall): string => {
  switch (call.state) {
    case "connecting":
      return "đang kết nối";
    case "speaking":
      return "đang nói";
    case "paused":
      return "đang tạm dừng";
    default:
      return "đang nghe";
  }
};
