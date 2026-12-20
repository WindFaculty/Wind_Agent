import {
  ArrowUp,
  Check,
  ChevronDown,
  Cpu,
  FileText,
  Paperclip,
  Sparkles,
  Square,
  X,
} from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import type { ContentBlock, ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useDisabledKeys, useEnabledModels } from "../../state/catalogStore";
import { modelRefKey } from "../models/autoModel";
import { useEditorStore } from "../../state/editorStore";
import { cancelSession, sendPrompt, setSessionModel, steerSession } from "../../state/runtime";
import { latestUsage, useSessionStore } from "../../state/sessionStore";
import { contextUsagePercent } from "../workspace/StatusBar";
import { healthDotClass, pickerEntry, pickerGroups } from "../models/picker";
import { composerMode, ModeSwitcher } from "../planning/ModeSwitcher";
import {
  AUTO_MODEL,
  autoModelOptionValue,
  healthLabel,
  modelOptionValue,
  parseModelOptionValue,
} from "./turnFormat";

interface Attachment {
  path: string;
  startLine: number;
  endLine: number;
}

export type ComposerSubmitAction = "prompt" | "steer" | "none";

/** Quyết định gửi prompt mới hay chỉ dẫn giữa lượt khi bấm gửi / nhấn Enter. */
export function composerSubmitAction(
  streaming: boolean,
  hasContent: boolean,
  busy: boolean,
): ComposerSubmitAction {
  if (busy || !hasContent) return "none";
  return streaming ? "steer" : "prompt";
}

function ContextRing({ percent }: { percent: number | null }) {
  const value = Math.min(100, Math.max(0, percent ?? 0));
  const level =
    percent === null ? "unknown" : percent >= 90 ? "high" : percent >= 75 ? "warn" : "ok";
  return (
    <span
      className="context-indicator"
      data-testid="context-ring"
      data-level={level}
      title={percent === null ? vi.chat.contextUnknown : vi.chat.contextRing(percent)}
      role="img"
      aria-label={percent === null ? vi.chat.contextUnknown : vi.chat.contextRing(percent)}
    >
      <span className="context-ring">
        <svg viewBox="0 0 20 20" aria-hidden="true">
          <circle className="context-ring-track" cx="10" cy="10" r="8" />
          {value > 0 ? (
            <circle
              className="context-ring-value"
              cx="10"
              cy="10"
              r="8"
              pathLength={100}
              strokeDasharray={`${value} ${100 - value}`}
            />
          ) : null}
        </svg>
      </span>
      <span className="context-ring-label" data-testid="context-ring-label">
        {percent === null ? vi.chat.contextDash : vi.chat.contextPercent(percent)}
      </span>
    </span>
  );
}

export function Composer({ sessionId, workspaceId }: { sessionId: string; workspaceId: string }) {
  const models = useEnabledModels();
  const disabled = useDisabledKeys();
  const modelRef = useSessionStore((state) => state.sessions[sessionId]?.modelRef);
  const session = useSessionStore((state) => state.sessions[sessionId]);
  const streaming = session?.currentTurnId !== undefined;
  const mode = composerMode(session);
  const selection = useEditorStore((state) => state.selection);
  const [text, setText] = useState("");
  const [attachment, setAttachment] = useState<Attachment | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    const node = inputRef.current;
    if (!node) return;
    node.style.height = "auto";
    node.style.height = `${Math.min(node.scrollHeight, 190)}px`;
  }, [text]);

  const groups = pickerGroups(models);
  const inactive = modelRef && disabled.has(modelRefKey(modelRef));
  const value = modelRef ? modelOptionValue(modelRef) : autoModelOptionValue();
  const current = pickerEntry(groups, value);
  const entry =
    modelRef === undefined
      ? undefined
      : models.find(
          (candidate) =>
            candidate.provider_id === modelRef.provider_id &&
            candidate.model_id === modelRef.model_id,
        );
  const percent = contextUsagePercent(latestUsage(session), entry?.context_window);
  const attachable = selection !== null && selection.workspaceId === workspaceId;

  function attachSelection() {
    if (!selection || selection.workspaceId !== workspaceId) return;
    setAttachment({
      path: selection.path,
      startLine: selection.startLine,
      endLine: selection.endLine,
    });
  }

  async function send() {
    const content: ContentBlock[] = [];
    if (text.trim().length > 0) content.push({ type: "text", text: text.trim() });
    if (attachment) {
      content.push({
        type: "file",
        path: attachment.path,
        range: { start_line: attachment.startLine, end_line: attachment.endLine },
      });
    }
    const action = composerSubmitAction(streaming, content.length > 0, busy);
    if (action === "none") return;
    setBusy(true);
    setError(null);
    try {
      if (action === "steer") {
        const accepted = await steerSession(sessionId, content).catch(() => false);
        if (accepted) {
          setText("");
          setAttachment(null);
          return;
        }
      }
      if (inactive) {
        setError(vi.models.inactive);
        return;
      }
      await sendPrompt(sessionId, content, modelRef ?? AUTO_MODEL);
      setText("");
      setAttachment(null);
    } catch {
      setError(vi.chat.sendFailed);
    } finally {
      setBusy(false);
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Escape" && streaming) {
      event.preventDefault();
      void cancel();
      return;
    }
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void send();
    }
  }

  function changeModel(next: string) {
    const ref: ModelRef | null = parseModelOptionValue(next);
    if (!ref) return;
    setError(null);
    void setSessionModel(sessionId, ref).catch(() => {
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

  const modelLabel = inactive ? vi.models.disabled : current?.label ?? vi.chat.noModel;
  const isModelEmpty = !inactive && !current?.label;

  return (
    <div className="composer">
      {attachment ? (
        <div className="composer-attachments">
          <div className="attachment-chip" data-testid="composer-attachment">
            <FileText size={13} aria-hidden="true" />
            <span>{vi.chat.fileAttachment(attachment.path, attachment.startLine, attachment.endLine)}</span>
            <button
              type="button"
              className="ghost icon-button"
              onClick={() => setAttachment(null)}
              aria-label={vi.chat.removeAttachment}
              title={vi.chat.removeAttachment}
            >
              <X size={12} aria-hidden="true" />
            </button>
          </div>
        </div>
      ) : null}
      <textarea
        ref={inputRef}
        className="composer-input"
        value={text}
        placeholder={
          streaming
            ? vi.chat.steerPlaceholder
            : mode && mode !== "normal"
              ? vi.planning.placeholder
              : vi.chat.placeholder
        }
        onChange={(event) => setText(event.target.value)}
        onKeyDown={onKeyDown}
        rows={2}
      />
      {error ? <p className="error-text composer-error">{error}</p> : null}
      <div className="composer-row">
        <div className="composer-left">
          <button
            type="button"
            className="ghost icon-button composer-attach-btn"
            data-testid="composer-attach"
            onClick={attachSelection}
            disabled={!attachable}
            aria-label={vi.chat.attachTooltip}
            title={vi.chat.attachTooltip}
          >
            <Paperclip size={15} aria-hidden="true" />
          </button>
          <div
            className="model-picker-wrap"
            onBlur={(event) => {
              if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                setPickerOpen(false);
              }
            }}
          >
            <button
              type="button"
              className={`model-picker${isModelEmpty ? " is-empty" : ""}`}
              data-testid="model-picker"
              aria-label={vi.chat.model}
              aria-haspopup="listbox"
              aria-expanded={pickerOpen}
              title={current?.disabledReason ?? current?.label ?? vi.chat.noModel}
              onClick={() => setPickerOpen((open) => !open)}
              onKeyDown={(event) => {
                if (event.key === "Escape") setPickerOpen(false);
              }}
            >
              {entry?.health ? (
                <span
                  className={`health-dot health-${entry.health.state}`}
                  data-testid="model-health"
                  title={healthLabel(entry.health.state)}
                  aria-label={healthLabel(entry.health.state)}
                  role="img"
                />
              ) : current?.auto ? (
                <Sparkles size={13} aria-hidden="true" />
              ) : (
                <Cpu size={13} aria-hidden="true" />
              )}
              <span className="model-picker-text">{modelLabel}</span>
              <ChevronDown size={13} className="model-picker-chevron" aria-hidden="true" />
            </button>
            {pickerOpen ? (
              <div
                className="model-menu"
                data-testid="model-picker-menu"
                role="listbox"
                aria-label={vi.chat.model}
              >
                {groups.map((group) => (
                  <div key={group.key} className="model-menu-group">
                    {group.auto ? null : (
                      <div className="model-menu-title">{group.label}</div>
                    )}
                    {group.entries.map((option) => (
                      <button
                        key={option.value}
                        type="button"
                        role="option"
                        className="model-option"
                        data-testid="model-option"
                        data-value={option.value}
                        data-auto={option.auto ? "true" : undefined}
                        data-disabled={option.disabled ? "true" : undefined}
                        data-health={option.health}
                        aria-selected={option.value === value}
                        disabled={option.disabled}
                        title={option.disabledReason ?? option.label}
                        onClick={() => {
                          changeModel(option.value);
                          setPickerOpen(false);
                        }}
                      >
                        {option.auto ? (
                          <Sparkles size={12} aria-hidden="true" />
                        ) : (
                          <span
                            className={`health-dot ${healthDotClass(option.health)}`}
                            data-testid="model-option-health"
                            aria-hidden="true"
                          />
                        )}
                        <span className="model-option-label">{option.label}</span>
                        {option.tags.map((tag) => (
                          <span key={tag} className="badge">
                            {tag}
                          </span>
                        ))}
                        {option.value === value ? (
                          <Check size={13} aria-hidden="true" />
                        ) : null}
                      </button>
                    ))}
                  </div>
                ))}
              </div>
            ) : null}
          </div>
          <ModeSwitcher key={sessionId} sessionId={sessionId} sending={busy} />
        </div>
        <div className="composer-right">
          <ContextRing percent={percent} />
          {streaming ? (
            <button
              type="button"
              className="danger icon-button"
              data-testid="composer-stop"
              onClick={() => void cancel()}
              aria-label={vi.chat.cancelTurn}
              title={vi.chat.cancelTurn}
            >
              <Square size={13} aria-hidden="true" />
            </button>
          ) : null}
          <button
            type="button"
            className="primary icon-button"
            data-testid="composer-send"
            onClick={() => void send()}
            disabled={busy || (text.trim().length === 0 && !attachment)}
            aria-label={busy ? vi.chat.sending : streaming ? vi.chat.steer : vi.chat.send}
            title={busy ? vi.chat.sending : streaming ? vi.chat.steer : vi.chat.send}
          >
            <ArrowUp size={15} strokeWidth={2.2} aria-hidden="true" />
          </button>
        </div>
      </div>
    </div>
  );
}
