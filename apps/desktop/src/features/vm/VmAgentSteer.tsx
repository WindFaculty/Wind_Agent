import { Send } from "lucide-react";
import { useState } from "react";
import type { ContentBlock } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { steerSession } from "../../state/runtime";

/** Ô gửi chỉ dẫn ngắn cho agent đang chạy trong máy ảo (G6 V6-B). */
export function VmAgentSteer({ sessionId }: { sessionId: string }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);

  async function submit() {
    const trimmed = text.trim();
    if (busy || trimmed.length === 0) return;
    setBusy(true);
    setStatus(null);
    setFailed(false);
    try {
      const content: ContentBlock[] = [{ type: "text", text: trimmed }];
      const accepted = await steerSession(sessionId, content);
      if (accepted) {
        setText("");
        setStatus(vi.vmSteer.sent);
      } else {
        setFailed(true);
        setStatus(vi.vmSteer.notRunning);
      }
    } catch {
      setFailed(true);
      setStatus(vi.vmSteer.failed);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="vm-agent-steer" data-testid="vm-agent-steer">
      <input
        className="vm-input"
        value={text}
        placeholder={vi.vmSteer.placeholder}
        aria-label={vi.vmSteer.label}
        data-testid="vm-agent-steer-input"
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) {
            event.preventDefault();
            void submit();
          }
        }}
        disabled={busy}
      />
      <button
        type="button"
        className="ghost small"
        data-testid="vm-agent-steer-send"
        onClick={() => void submit()}
        disabled={busy || text.trim().length === 0}
        aria-label={vi.vmSteer.send}
        title={vi.vmSteer.send}
      >
        <Send size={12} aria-hidden="true" />
        <span>{vi.vmSteer.send}</span>
      </button>
      {status ? (
        <p
          className={failed ? "error-text" : "muted"}
          role={failed ? "alert" : "status"}
          data-testid="vm-agent-steer-status"
        >
          {status}
        </p>
      ) : null}
    </div>
  );
}
