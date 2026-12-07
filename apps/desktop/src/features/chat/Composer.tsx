import { useState, type KeyboardEvent } from "react";
import type { ContentBlock, ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useCatalogStore } from "../../state/catalogStore";
import { useEditorStore } from "../../state/editorStore";
import { cancelSession, sendPrompt, setSessionModel } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";

interface Attachment {
  path: string;
  startLine: number;
  endLine: number;
}

function modelKey(model: ModelRef): string {
  return `${model.provider_id}|${model.model_id}`;
}

export function Composer({ sessionId, workspaceId }: { sessionId: string; workspaceId: string }) {
  const models = useCatalogStore((state) => state.models);
  const modelRef = useSessionStore((state) => state.sessions[sessionId]?.modelRef);
  const streaming = useSessionStore(
    (state) => state.sessions[sessionId]?.currentTurnId !== undefined,
  );
  const [text, setText] = useState("");
  const [attachment, setAttachment] = useState<Attachment | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const selected = modelRef ?? models[0];
  const value = selected ? modelKey(selected) : "";

  function attachSelection() {
    const selection = useEditorStore.getState().selection;
    if (!selection || selection.workspaceId !== workspaceId) return;
    setAttachment({
      path: selection.path,
      startLine: selection.startLine,
      endLine: selection.endLine,
    });
  }

  async function send() {
    if (busy || streaming) return;
    const content: ContentBlock[] = [];
    if (text.trim().length > 0) content.push({ type: "text", text: text.trim() });
    if (attachment) {
      content.push({
        type: "file",
        path: attachment.path,
        range: { start_line: attachment.startLine, end_line: attachment.endLine },
      });
    }
    if (content.length === 0) return;
    setBusy(true);
    setError(null);
    try {
      await sendPrompt(sessionId, content, modelRef);
      setText("");
      setAttachment(null);
    } catch {
      setError(vi.chat.sendFailed);
    } finally {
      setBusy(false);
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void send();
    }
  }

  function changeModel(next: string) {
    const [providerId, ...rest] = next.split("|");
    const modelId = rest.join("|");
    if (!providerId || !modelId) return;
    setError(null);
    void setSessionModel(sessionId, { provider_id: providerId, model_id: modelId }).catch(() => {
      setError(vi.chat.modelChangeFailed);
    });
  }

  async function cancel() {
    setError(null);
    try {
      await cancelSession(sessionId);
    } catch {
      setError(vi.chat.sendFailed);
    }
  }

  return (
    <div className="composer">
      {attachment ? (
        <div className="attachment-chip">
          <span>{vi.chat.fileAttachment(attachment.path, attachment.startLine, attachment.endLine)}</span>
          <button
            type="button"
            className="ghost small"
            onClick={() => setAttachment(null)}
            aria-label={vi.chat.removeAttachment}
          >
            ×
          </button>
        </div>
      ) : null}
      <textarea
        className="composer-input"
        value={text}
        placeholder={vi.chat.placeholder}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={onKeyDown}
        rows={3}
      />
      {error ? <p className="error-text">{error}</p> : null}
      <div className="composer-row">
        <select
          className="model-picker"
          aria-label={vi.chat.model}
          value={value}
          onChange={(event) => changeModel(event.target.value)}
          disabled={models.length === 0}
        >
          {models.length === 0 ? <option value="">{vi.chat.noModel}</option> : null}
          {models.map((model) => (
            <option key={modelKey(model)} value={modelKey(model)}>
              {model.display_name}
            </option>
          ))}
        </select>
        <button type="button" className="ghost small" onClick={attachSelection}>
          {vi.chat.attaching}
        </button>
        {streaming ? (
          <button type="button" className="danger" onClick={() => void cancel()}>
            {vi.chat.cancel}
          </button>
        ) : (
          <button
            type="button"
            className="primary"
            onClick={() => void send()}
            disabled={busy || (text.trim().length === 0 && !attachment)}
          >
            {busy ? vi.chat.sending : vi.chat.send}
          </button>
        )}
      </div>
    </div>
  );
}
