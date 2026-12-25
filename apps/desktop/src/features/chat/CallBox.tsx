import { Mic, MicOff, PhoneOff } from "lucide-react";
import { callWords, type useCall } from "@/entities/call";
import type { VoiceCall } from "@/shared/api";
import { Button, IconButton } from "@/shared/ui/Button";
import { Wind } from "@/shared/ui/Wind";
import css from "./CallBox.module.css";

/** The running voice call, above the text box. What is said appears in the conversation itself. */
export function CallBox({ voice, call }: { voice: ReturnType<typeof useCall>; call: VoiceCall }) {
  const { muted, mute, busy } = voice;
  const paused = call.state === "paused";
  return (
    <section className={css.call} aria-label="Cuộc gọi với agent chính">
      <header>
        <b role="status">Agent chính {muted && !paused ? "không nghe" : callWords(call)}</b>
        <IconButton label={muted ? "Bật micro" : "Tắt micro"} aria-pressed={muted} onClick={() => mute(!muted)}>
          {muted ? <MicOff /> : <Mic />}
        </IconButton>
        <Button tone="danger" disabled={busy} onClick={() => void voice.stop()}>
          <PhoneOff />
          Kết thúc
        </Button>
      </header>
      <Wind live={!muted && !paused} className={css.wind} />
      <p>
        {paused
          ? (call.reason ?? "Cuộc gọi chạy tiếp khi cuộc gọi kia kết thúc.")
          : muted
            ? "Micro đang tắt, agent không nghe thấy bạn."
            : "Bạn cứ nói, không cần bấm gì thêm."}
      </p>
    </section>
  );
}
