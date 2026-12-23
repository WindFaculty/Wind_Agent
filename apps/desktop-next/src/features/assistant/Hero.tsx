import { Mic, MicOff, PhoneOff } from "lucide-react";
import { useCall } from "@/entities/call";
import type { AssistantStatus, VoiceCall } from "@/shared/api";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Wind } from "@/shared/ui/Wind";
import css from "./Assistant.module.css";

function words(call: VoiceCall | undefined, muted: boolean, other: boolean): readonly [string, string] {
  if (!call)
    return other
      ? ["Sẵn sàng", "Bạn đang nói với agent chính. Gọi trợ lý sẽ tạm dừng cuộc gọi đó."]
      : ["Sẵn sàng", "Bật cuộc gọi để nói, hoặc gõ ở bên dưới."];
  if (call.state === "paused") return ["Đang tạm dừng", call.reason ?? "Cuộc gọi chạy tiếp khi cuộc gọi kia kết thúc."];
  if (call.state === "connecting") return ["Đang kết nối", "Chờ một chút rồi hãy nói."];
  if (muted) return ["Micro đang tắt", "Trợ lý không nghe thấy bạn cho tới khi bật lại."];
  const [title] = call.state === "speaking" ? ["Tôi đang trả lời"] : ["Tôi đang nghe"];
  return [title, "Bạn cứ nói, không cần bấm gì thêm."];
}

export function Hero({ status }: { status: AssistantStatus }) {
  const go = useNavigation((navigation) => navigation.go);
  const voice = useCall({ kind: "assistant" });
  const { call, other, muted, mute, busy, problem } = voice;
  const running = call !== undefined && call.state !== "paused";
  const [title, detail] = words(call, muted, other !== undefined);

  if (!status.has_gemini_key)
    return (
      <section className={css.hero}>
        <h3>Trợ lý cần khóa Gemini</h3>
        <p>Nhập khóa cho provider Gemini ở trang Gateway rồi quay lại đây.</p>
        <Button tone="primary" onClick={() => go("gateway")}>
          Mở Gateway
        </Button>
      </section>
    );
  return (
    <section className={css.hero}>
      <Wind lines={9} live={running && !muted} className={css.wind} />
      <h3 role="status">{title}</h3>
      <p>{detail}</p>
      {(problem ?? status.error) && <p role="alert">{problem ?? status.error}</p>}
      {voice.available && (
        <div>
          {!running && (
            <Button tone="primary" disabled={busy} onClick={() => void voice.start()}>
              <Mic />
              {call ? "Nói tiếp với trợ lý" : "Gọi trợ lý"}
            </Button>
          )}
          {call && (
            <>
              <Button aria-pressed={muted} onClick={() => mute(!muted)}>
                {muted ? <Mic /> : <MicOff />}
                {muted ? "Bật micro" : "Tắt micro"}
              </Button>
              <Button tone="danger" disabled={busy} onClick={() => void voice.stop()}>
                <PhoneOff />
                Kết thúc
              </Button>
            </>
          )}
        </div>
      )}
    </section>
  );
}
