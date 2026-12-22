import {
  AlertTriangle,
  AppWindow,
  Check,
  CheckCircle2,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Loader2,
  Mic,
  MicOff,
  Monitor,
  MonitorOff,
  PhoneCall,
  PhoneOff,
  RefreshCw,
  Send,
  Settings2,
  Sparkles,
  Square,
  Trash2,
  Volume2,
  VolumeX,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { AssistantCaptureMode, AssistantMode } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useAssistantStore } from "../../state/assistantStore";
import { activeHost } from "../../state/runtime";
import "./assistant.css";

const LIVE_MODELS = [
  { id: "gemini-4-live", label: "Gemini 4 Live (Khuyên dùng)" },
  { id: "gemini-live-duplex-1", label: "Gemini Live Duplex 1" },
  { id: "gemini-live-1", label: "Gemini Live 1" },
];

const LIVE_VOICES = [
  { id: "Fola", label: "Fola (Tự nhiên)" },
  { id: "Puck", label: "Puck (Năng động)" },
  { id: "Kore", label: "Kore (Rõ ràng)" },
  { id: "Aoede", label: "Aoede (Ấm áp)" },
  { id: "Fenrir", label: "Fenrir (Trầm)" },
  { id: "Charon", label: "Charon (Điềm tĩnh)" },
];

const MODES: AssistantMode[] = ["dry_run", "background", "drive", "guide"];

export function AssistantPanel({
  workspaceId,
  sessionId,
}: {
  workspaceId: string;
  sessionId?: string;
}) {
  const t = vi.assistant;
  const state = useAssistantStore((s) => s.state);
  const modelId = useAssistantStore((s) => s.modelId);
  const voiceName = useAssistantStore((s) => s.voiceName);
  const hasGeminiKey = useAssistantStore((s) => s.hasGeminiKey);
  const error = useAssistantStore((s) => s.error);
  const captureMode = useAssistantStore((s) => s.captureMode);
  const captureTargetId = useAssistantStore((s) => s.captureTargetId);
  const captureTargetTitle = useAssistantStore((s) => s.captureTargetTitle);
  const screens = useAssistantStore((s) => s.screens);
  const windows = useAssistantStore((s) => s.windows);
  const loadingSources = useAssistantStore((s) => s.loadingSources);
  const previewUrl = useAssistantStore((s) => s.previewUrl);
  const previewSourceTitle = useAssistantStore((s) => s.previewSourceTitle);
  const previewWidth = useAssistantStore((s) => s.previewWidth);
  const previewHeight = useAssistantStore((s) => s.previewHeight);
  const micEnabled = useAssistantStore((s) => s.micEnabled);
  const speakerEnabled = useAssistantStore((s) => s.speakerEnabled);
  const speaking = useAssistantStore((s) => s.speaking);
  const micLevel = useAssistantStore((s) => s.micLevel);
  const messages = useAssistantStore((s) => s.messages);
  const mode = useAssistantStore((s) => s.mode);
  const plannerState = useAssistantStore((s) => s.plannerState);
  const plannerDetail = useAssistantStore((s) => s.plannerDetail);
  const plannerModel = useAssistantStore((s) => s.plannerModel);
  const decisionModel = useAssistantStore((s) => s.decisionModel);
  const tasks = useAssistantStore((s) => s.tasks);
  const pendingConfirms = useAssistantStore((s) => s.pendingConfirms);
  const recording = useAssistantStore((s) => s.recording);
  const transcribing = useAssistantStore((s) => s.transcribing);

  const [showSettings, setShowSettings] = useState(false);
  const [showPreview, setShowPreview] = useState(true);
  const [draft, setDraft] = useState("");
  const [promptingKey, setPromptingKey] = useState(false);
  const [plannerModelDraft, setPlannerModelDraft] = useState(plannerModel);
  const [decisionModelDraft, setDecisionModelDraft] = useState(decisionModel);
  const [configSaved, setConfigSaved] = useState(false);
  const feedRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    try {
      const host = activeHost();
      void useAssistantStore.getState().hydrate(host);
      void useAssistantStore.getState().refreshSources(host);
    } catch {
      // Host not ready yet.
    }
  }, []);

  useEffect(() => {
    try {
      const host = activeHost();
      void useAssistantStore.getState().syncContext(host, {
        workspaceId,
        ...(sessionId ? { sessionId } : {}),
      });
    } catch {
      // Ignore before host attaches.
    }
  }, [workspaceId, sessionId]);

  useEffect(() => {
    setPlannerModelDraft(plannerModel);
    setDecisionModelDraft(decisionModel);
  }, [plannerModel, decisionModel]);

  useEffect(() => {
    const el = feedRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [messages, pendingConfirms]);

  const isRunning = state === "connected" || state === "connecting";
  const plannerActive =
    plannerState === "planning" ||
    plannerState === "acting" ||
    plannerState === "awaiting_confirm";
  const orbActive = state === "connected" || plannerActive;
  const orbError = state === "error" || plannerState === "error";

  function statusLabel(): string {
    if (state === "error") return t.status.error;
    if (plannerState === "planning") return t.planner.status.planning;
    if (plannerState === "acting") return t.planner.status.acting;
    if (plannerState === "awaiting_confirm") return t.planner.status.awaitingConfirm;
    if (plannerState === "done") return t.planner.status.done;
    if (plannerState === "stopped") return t.planner.status.stopped;
    if (plannerState === "error") return t.planner.status.error;
    if (state === "connecting") return t.status.connecting;
    if (state === "connected") {
      if (speaking) return t.status.speaking;
      return micEnabled ? t.status.listening : t.status.connectedMuted;
    }
    return t.status.idle;
  }

  async function toggleCall() {
    const host = activeHost();
    const store = useAssistantStore.getState();
    if (isRunning) {
      await store.stop(host);
    } else {
      await store.start(host, {
        workspaceId,
        ...(sessionId ? { sessionId } : {}),
      });
    }
  }

  async function chooseCaptureMode(modeToSet: AssistantCaptureMode) {
    const host = activeHost();
    const store = useAssistantStore.getState();
    if (modeToSet !== "off" && screens.length === 0 && windows.length === 0) {
      await store.refreshSources(host);
    }
    const latest = useAssistantStore.getState();
    let targetId: string | undefined;
    if (modeToSet === "screen") {
      targetId =
        latest.screens.find((s) => s.id === latest.captureTargetId)?.id ??
        latest.screens.find((s) => s.is_primary)?.id ??
        latest.screens[0]?.id;
    } else if (modeToSet === "window") {
      targetId =
        latest.windows.find((w) => w.id === latest.captureTargetId)?.id ??
        latest.windows[0]?.id;
    }
    await store.setCapture(host, modeToSet, targetId);
  }

  async function chooseCaptureTarget(targetId: string) {
    if (!targetId) return;
    const host = activeHost();
    await useAssistantStore.getState().setCapture(host, captureMode, targetId);
  }

  async function refreshSources() {
    const host = activeHost();
    await useAssistantStore.getState().refreshSources(host);
  }

  async function configureGeminiKey() {
    if (promptingKey) return;
    setPromptingKey(true);
    try {
      const host = activeHost();
      const res = await host.call("credentials/prompt", { provider_id: "gemini" });
      if (res.stored) {
        await useAssistantStore.getState().hydrate(host);
      }
    } finally {
      setPromptingKey(false);
    }
  }

  async function submitText() {
    const trimmed = draft.trim();
    if (!trimmed) return;
    setDraft("");
    const host = activeHost();
    const store = useAssistantStore.getState();
    if (store.state === "connected") {
      await store.sendText(host, trimmed);
      return;
    }
    await store.runTask(host, trimmed);
  }

  async function chooseMode(nextMode: AssistantMode) {
    const host = activeHost();
    await useAssistantStore.getState().setMode(host, nextMode);
  }

  async function stopPlannerTask() {
    const host = activeHost();
    await useAssistantStore.getState().stopTask(host);
  }

  async function answerConfirm(confirmId: string, approved: boolean) {
    const host = activeHost();
    await useAssistantStore.getState().confirmReply(host, confirmId, approved);
  }

  async function applyConfig() {
    const host = activeHost();
    await useAssistantStore.getState().setConfig(host, {
      planner_model: plannerModelDraft.trim(),
      decision_model: decisionModelDraft.trim(),
    });
    setConfigSaved(true);
  }

  function startPushToTalk() {
    if (transcribing) return;
    void useAssistantStore.getState().startPushToTalk();
  }

  function finishPushToTalk() {
    try {
      const host = activeHost();
      void useAssistantStore.getState().stopPushToTalk(host);
    } catch {
      useAssistantStore.getState().cancelPushToTalk();
    }
  }

  function cancelPushToTalk() {
    useAssistantStore.getState().cancelPushToTalk();
  }

  const orbScale = orbActive ? 1 + Math.min(0.18, micLevel * 0.2) : 1;

  return (
    <div className="assistant-pane" data-testid="assistant-panel">
      <section className="assistant-hero">
        <div className="assistant-top-row">
          <div className="assistant-brand">
            <div
              className={`assistant-orb${orbActive ? " is-connected" : ""}${speaking || recording ? " is-speaking" : ""}${orbError ? " is-error" : ""}`}
              style={{ transform: `scale(${orbScale.toFixed(2)})` }}
              aria-hidden="true"
            >
              <Sparkles size={15} />
            </div>
            <div className="assistant-title-block">
              <span className="assistant-title">{t.title}</span>
              <span
                className="assistant-subtitle"
                data-testid="assistant-status-text"
                title={plannerDetail ?? undefined}
              >
                <span className={`assistant-status-dot is-${state}`} aria-hidden="true" />
                <span>{statusLabel()}</span>
              </span>
            </div>
          </div>

          <div className="assistant-top-actions">
            {messages.length > 0 ? (
              <button
                type="button"
                className="assistant-icon-btn"
                title={t.clearMessages}
                aria-label={t.clearMessages}
                onClick={() => useAssistantStore.getState().clearMessages()}
              >
                <Trash2 size={14} />
              </button>
            ) : null}
            <button
              type="button"
              className={`assistant-icon-btn${showSettings ? " is-active" : ""}`}
              title={t.settingsToggle}
              aria-label={t.settingsToggle}
              data-testid="assistant-settings-toggle"
              onClick={() => setShowSettings((prev) => !prev)}
            >
              <Settings2 size={14} />
            </button>
          </div>
        </div>

        <div
          className="assistant-segment assistant-mode-segment"
          role="group"
          aria-label={t.planner.ariaLabel}
          data-testid="assistant-mode-bar"
        >
          {MODES.map((entry) => (
            <button
              key={entry}
              type="button"
              className={mode === entry ? "is-active" : ""}
              data-testid={`assistant-mode-${entry}`}
              aria-pressed={mode === entry}
              onClick={() => void chooseMode(entry)}
            >
              <span>{t.planner.modes[entry]}</span>
            </button>
          ))}
        </div>

        {plannerDetail && (plannerActive || plannerState === "error") ? (
          <div className="assistant-planner-detail" data-testid="assistant-planner-detail">
            <span>{plannerDetail}</span>
            {plannerActive ? (
              <button
                type="button"
                className="ghost small assistant-stop-task-btn"
                data-testid="assistant-stop-task"
                onClick={() => void stopPlannerTask()}
              >
                <Square size={11} aria-hidden="true" />
                <span>{t.planner.stopTask}</span>
              </button>
            ) : null}
          </div>
        ) : null}

        {showSettings ? (
          <div className="assistant-settings" data-testid="assistant-settings">
            <div className="assistant-field">
              <label htmlFor="assistant-model-select">{t.modelLabel}</label>
              <select
                id="assistant-model-select"
                value={modelId}
                disabled={isRunning}
                onChange={(e) => useAssistantStore.getState().setModelId(e.target.value)}
              >
                {LIVE_MODELS.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.label}
                  </option>
                ))}
              </select>
            </div>
            <div className="assistant-field">
              <label htmlFor="assistant-voice-select">{t.voiceLabel}</label>
              <select
                id="assistant-voice-select"
                value={voiceName}
                disabled={isRunning}
                onChange={(e) => useAssistantStore.getState().setVoiceName(e.target.value)}
              >
                {LIVE_VOICES.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.label}
                  </option>
                ))}
              </select>
            </div>
            <div className="assistant-field">
              <label htmlFor="assistant-planner-model">{t.planner.plannerModelLabel}</label>
              <input
                id="assistant-planner-model"
                data-testid="assistant-planner-model"
                value={plannerModelDraft}
                onChange={(e) => {
                  setPlannerModelDraft(e.target.value);
                  setConfigSaved(false);
                }}
              />
            </div>
            <div className="assistant-field">
              <label htmlFor="assistant-decision-model">{t.planner.decisionModelLabel}</label>
              <input
                id="assistant-decision-model"
                data-testid="assistant-decision-model"
                value={decisionModelDraft}
                onChange={(e) => {
                  setDecisionModelDraft(e.target.value);
                  setConfigSaved(false);
                }}
              />
            </div>
            <div className="assistant-settings-actions">
              <button
                type="button"
                className="primary small"
                data-testid="assistant-apply-config"
                onClick={() => void applyConfig()}
              >
                <span>{t.planner.applyConfig}</span>
              </button>
              {configSaved ? <span className="assistant-config-saved">{t.planner.configSaved}</span> : null}
            </div>
          </div>
        ) : null}

        {!hasGeminiKey ? (
          <div className="assistant-key-banner" data-testid="assistant-missing-key">
            <span>{t.missingKey}</span>
            <button
              type="button"
              className="primary small"
              disabled={promptingKey}
              onClick={() => void configureGeminiKey()}
            >
              <KeyRound size={12} aria-hidden="true" />
              <span>{t.enterKey}</span>
            </button>
          </div>
        ) : null}

        {error ? (
          <div className="assistant-error-banner" role="alert" data-testid="assistant-error">
            {error}
          </div>
        ) : null}

        <div className="assistant-controls">
          <button
            type="button"
            className={`assistant-call-btn ${isRunning ? "is-stop" : "is-start"}`}
            data-testid="assistant-call-toggle"
            onClick={() => void toggleCall()}
          >
            {state === "connecting" ? (
              <>
                <Loader2 size={14} className="tool-spin" aria-hidden="true" />
                <span>{t.connectingBtn}</span>
              </>
            ) : isRunning ? (
              <>
                <PhoneOff size={14} aria-hidden="true" />
                <span>{t.stopBtn}</span>
              </>
            ) : (
              <>
                <PhoneCall size={14} aria-hidden="true" />
                <span>{t.startBtn}</span>
              </>
            )}
          </button>

          <button
            type="button"
            className={`assistant-media-btn${micEnabled ? "" : " is-muted"}`}
            title={micEnabled ? t.micMute : t.micUnmute}
            aria-label={micEnabled ? t.micMute : t.micUnmute}
            data-testid="assistant-mic-toggle"
            onClick={() => useAssistantStore.getState().setMicEnabled(!micEnabled)}
          >
            {micEnabled ? <Mic size={15} /> : <MicOff size={15} />}
          </button>

          <button
            type="button"
            className={`assistant-media-btn${speakerEnabled ? "" : " is-muted"}`}
            title={speakerEnabled ? t.speakerMute : t.speakerUnmute}
            aria-label={speakerEnabled ? t.speakerMute : t.speakerUnmute}
            data-testid="assistant-speaker-toggle"
            onClick={() => useAssistantStore.getState().setSpeakerEnabled(!speakerEnabled)}
          >
            {speakerEnabled ? <Volume2 size={15} /> : <VolumeX size={15} />}
          </button>
        </div>

        {state === "connected" ? (
          <div className="assistant-meter" aria-hidden="true">
            <div
              className="assistant-meter-fill"
              style={{ width: `${Math.round(Math.max(speaking ? 65 : 0, micLevel * 100))}%` }}
            />
          </div>
        ) : null}
      </section>

      <section className="assistant-vision" aria-label={t.visionAria}>
        <div className="assistant-segment" role="group" aria-label={t.visionModeAria}>
          <button
            type="button"
            className={captureMode === "off" ? "is-active" : ""}
            data-testid="assistant-capture-off"
            onClick={() => void chooseCaptureMode("off")}
          >
            <MonitorOff size={12} aria-hidden="true" />
            <span>{t.captureOff}</span>
          </button>
          <button
            type="button"
            className={captureMode === "screen" ? "is-active" : ""}
            data-testid="assistant-capture-screen"
            onClick={() => void chooseCaptureMode("screen")}
          >
            <Monitor size={12} aria-hidden="true" />
            <span>{t.captureScreen}</span>
          </button>
          <button
            type="button"
            className={captureMode === "window" ? "is-active" : ""}
            data-testid="assistant-capture-window"
            onClick={() => void chooseCaptureMode("window")}
          >
            <AppWindow size={12} aria-hidden="true" />
            <span>{t.captureWindow}</span>
          </button>
        </div>

        {captureMode !== "off" ? (
          <div className="assistant-source-row">
            <select
              aria-label={captureMode === "screen" ? t.selectScreenAria : t.selectWindowAria}
              data-testid="assistant-source-select"
              value={captureTargetId ?? ""}
              onChange={(e) => void chooseCaptureTarget(e.target.value)}
            >
              {captureMode === "screen" ? (
                screens.length === 0 ? (
                  <option value="">{t.findingScreens}</option>
                ) : (
                  screens.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.title}
                    </option>
                  ))
                )
              ) : windows.length === 0 ? (
                <option value="">{t.noWindows}</option>
              ) : (
                windows.map((w) => (
                  <option key={w.id} value={w.id}>
                    {t.windowOption(w.title, Number(w.width), Number(w.height))}
                  </option>
                ))
              )}
            </select>
            <button
              type="button"
              className="assistant-icon-btn"
              title={t.refreshSources}
              aria-label={t.refreshSources}
              data-testid="assistant-refresh-sources"
              disabled={loadingSources}
              onClick={() => void refreshSources()}
            >
              <RefreshCw size={13} className={loadingSources ? "tool-spin" : ""} />
            </button>
            <button
              type="button"
              className="assistant-icon-btn"
              title={showPreview ? t.hidePreview : t.showPreview}
              aria-label={showPreview ? t.hidePreview : t.showPreview}
              onClick={() => setShowPreview((prev) => !prev)}
            >
              {showPreview ? <Eye size={13} /> : <EyeOff size={13} />}
            </button>
          </div>
        ) : null}

        {captureMode !== "off" && showPreview ? (
          <div className="assistant-preview" data-testid="assistant-preview">
            <div className="assistant-preview-head">
              <span
                className="assistant-preview-title"
                title={previewSourceTitle ?? captureTargetTitle ?? ""}
              >
                {previewSourceTitle ?? captureTargetTitle ?? t.sharingFallback}
              </span>
              <span className="assistant-live-pill">
                {state === "connected" || plannerActive ? t.livePill : t.previewPill}
              </span>
            </div>
            {previewUrl ? (
              <img
                src={previewUrl}
                alt={t.previewAlt(previewWidth, previewHeight)}
                className="assistant-preview-img"
                data-testid="assistant-preview-img"
              />
            ) : (
              <div className="assistant-preview-empty">{t.previewEmpty}</div>
            )}
          </div>
        ) : null}
      </section>

      {tasks.length > 0 ? (
        <section className="assistant-tasks" data-testid="assistant-tasks" aria-label={t.planner.tasksTitle}>
          <div className="assistant-tasks-head">{t.planner.tasksTitle}</div>
          <ul>
            {tasks.slice(-6).map((task) => (
              <li key={task.id} className={`is-${task.status}`} data-testid="assistant-task-item">
                <span className="assistant-task-id">#{task.id}</span>
                <span className="assistant-task-title" title={task.outcome ?? task.title}>
                  {task.title}
                </span>
                <span className="assistant-task-status">
                  {t.planner.taskStatus[task.status]}
                </span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}

      {pendingConfirms.length > 0 ? (
        <section className="assistant-confirms" data-testid="assistant-confirms">
          {pendingConfirms.map((confirm) => (
            <div
              key={confirm.confirmId}
              className="assistant-confirm-card"
              data-testid="assistant-confirm-card"
            >
              <div className="assistant-confirm-head">
                <AlertTriangle size={14} aria-hidden="true" />
                <strong>{t.planner.confirmTitle}</strong>
                <span className="assistant-confirm-risk">{t.planner.confirmRisk(confirm.risk)}</span>
              </div>
              <code className="assistant-confirm-line">{confirm.line}</code>
              <p className="assistant-confirm-reason">{confirm.reason}</p>
              <div className="assistant-confirm-actions">
                <button
                  type="button"
                  className="primary small"
                  data-testid="assistant-confirm-allow"
                  onClick={() => void answerConfirm(confirm.confirmId, true)}
                >
                  <Check size={12} aria-hidden="true" />
                  <span>{t.planner.confirmAllow}</span>
                </button>
                <button
                  type="button"
                  className="ghost small"
                  data-testid="assistant-confirm-deny"
                  onClick={() => void answerConfirm(confirm.confirmId, false)}
                >
                  <X size={12} aria-hidden="true" />
                  <span>{t.planner.confirmDeny}</span>
                </button>
              </div>
            </div>
          ))}
        </section>
      ) : null}

      <div className="assistant-feed" ref={feedRef} data-testid="assistant-feed">
        {messages.length === 0 ? (
          <div className="assistant-empty">
            <div className="assistant-empty-head">
              <h3>{t.emptyTitle}</h3>
              <p>
                {t.emptyLeadPrefix}
                <strong>{t.startBtn}</strong>
                {t.emptyLeadSuffix}
              </p>
            </div>
            <ul className="assistant-caps">
              <li>
                <Mic size={14} aria-hidden="true" />
                <span>
                  <strong>{t.capVoiceTitle}</strong>
                  {t.capVoiceDesc}
                </span>
              </li>
              <li>
                <Monitor size={14} aria-hidden="true" />
                <span>
                  <strong>{t.capVisionTitle}</strong>
                  {t.capVisionDesc}
                </span>
              </li>
              <li>
                <Globe size={14} aria-hidden="true" />
                <span>
                  <strong>{t.capSearchTitle}</strong>
                  {t.capSearchDesc}
                </span>
              </li>
              <li>
                <Wrench size={14} aria-hidden="true" />
                <span>
                  <strong>{t.capWorkTitle}</strong>
                  {t.capWorkDesc}
                </span>
              </li>
            </ul>
          </div>
        ) : (
          messages.map((msg) => {
            if (msg.kind === "tool") {
              const status = msg.toolStatus ?? "running";
              return (
                <div
                  key={msg.id}
                  className={`assistant-tool-chip is-${status}`}
                  data-testid="assistant-tool-chip"
                  title={msg.toolName}
                >
                  {status === "running" ? (
                    <Loader2 size={12} className="tool-spin" aria-hidden="true" />
                  ) : status === "completed" ? (
                    <CheckCircle2 size={12} aria-hidden="true" />
                  ) : (
                    <XCircle size={12} aria-hidden="true" />
                  )}
                  <span>{msg.text}</span>
                </div>
              );
            }
            if (msg.kind === "sources" && msg.sources) {
              return (
                <div key={msg.id} className="assistant-sources" data-testid="assistant-sources">
                  {msg.sources.map((src, idx) => (
                    <a
                      key={`${src.url}-${idx}`}
                      href={src.url}
                      target="_blank"
                      rel="noreferrer"
                      className="assistant-source-chip"
                      title={src.url}
                    >
                      <Globe size={11} aria-hidden="true" />
                      <span>{src.title}</span>
                    </a>
                  ))}
                </div>
              );
            }
            return (
              <div
                key={msg.id}
                className={`assistant-msg assistant-msg-${msg.kind}`}
                data-testid={`assistant-msg-${msg.kind}`}
              >
                <span className="assistant-msg-label">
                  {msg.kind === "user" ? t.authorUser : t.authorAssistant}
                </span>
                <div className="assistant-bubble">
                  {msg.text}
                  {msg.streaming ? <span className="streaming-dot" aria-hidden="true" /> : null}
                </div>
              </div>
            );
          })
        )}
      </div>

      <form
        className="assistant-composer"
        onSubmit={(e) => {
          e.preventDefault();
          void submitText();
        }}
      >
        <button
          type="button"
          className={`assistant-ptt-btn${recording ? " is-recording" : ""}`}
          title={recording ? t.planner.pttRecording : t.planner.ptt}
          aria-label={recording ? t.planner.pttRecording : t.planner.ptt}
          data-testid="assistant-ptt-btn"
          disabled={transcribing || isRunning}
          onPointerDown={(e) => {
            e.preventDefault();
            try {
              e.currentTarget.setPointerCapture(e.pointerId);
            } catch {
              // pointer capture is best-effort
            }
            startPushToTalk();
          }}
          onPointerUp={(e) => {
            e.preventDefault();
            finishPushToTalk();
          }}
          onPointerCancel={() => cancelPushToTalk()}
        >
          {transcribing ? (
            <Loader2 size={14} className="tool-spin" aria-hidden="true" />
          ) : (
            <Mic size={14} aria-hidden="true" />
          )}
        </button>
        <textarea
          rows={1}
          value={draft}
          placeholder={
            recording
              ? t.planner.pttRecording
              : transcribing
                ? t.planner.transcribing
                : t.inputPlaceholder
          }
          data-testid="assistant-text-input"
          disabled={recording}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void submitText();
            }
          }}
        />
        <button
          type="submit"
          className="primary assistant-send-btn"
          title={t.sendMessage}
          aria-label={t.sendMessage}
          data-testid="assistant-send-btn"
          disabled={!draft.trim() || state === "connecting" || recording || transcribing}
        >
          <Send size={14} />
        </button>
      </form>
    </div>
  );
}
