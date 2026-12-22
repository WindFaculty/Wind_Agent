import { create } from "zustand";
import type {
  AssistantCaptureMode,
  AssistantMode,
  AssistantPlannerState,
  AssistantScreenSource,
  AssistantSource,
  AssistantState,
  AssistantTask,
  AssistantToolStatus,
  AssistantUpdate,
  AssistantWindowSource,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";
import {
  base64ToUint8,
  liveAudioEngine,
  pushToTalkRecorder,
} from "../features/assistant/audioEngine";

export type AssistantMessageKind = "user" | "assistant" | "tool" | "sources";

export interface AssistantMessage {
  id: string;
  kind: AssistantMessageKind;
  text: string;
  streaming?: boolean;
  toolCallId?: string;
  toolName?: string;
  toolStatus?: AssistantToolStatus;
  sources?: AssistantSource[];
  timestamp: number;
}

export interface AssistantConfirm {
  confirmId: string;
  line: string;
  reason: string;
  risk: number;
}

export interface AssistantConfigUpdate {
  planner_model?: string;
  decision_model?: string;
  stt_model?: string;
}

export interface AssistantStoreState {
  state: AssistantState;
  modelId: string;
  voiceName: string;
  hasGeminiKey: boolean;
  error: string | null;
  captureMode: AssistantCaptureMode;
  captureTargetId: string | null;
  captureTargetTitle: string | null;
  screens: AssistantScreenSource[];
  windows: AssistantWindowSource[];
  loadingSources: boolean;
  previewUrl: string | null;
  previewSourceTitle: string | null;
  previewWidth: number;
  previewHeight: number;
  micEnabled: boolean;
  speakerEnabled: boolean;
  speaking: boolean;
  micLevel: number;
  messages: AssistantMessage[];
  mode: AssistantMode;
  plannerState: AssistantPlannerState;
  plannerDetail: string | null;
  plannerModel: string;
  decisionModel: string;
  sttModel: string | null;
  tasks: AssistantTask[];
  pendingConfirms: AssistantConfirm[];
  recording: boolean;
  transcribing: boolean;
  hydrate(host: HostClient): Promise<void>;
  refreshSources(host: HostClient): Promise<void>;
  setModelId(modelId: string): void;
  setVoiceName(voiceName: string): void;
  setMicEnabled(enabled: boolean): void;
  setSpeakerEnabled(enabled: boolean): void;
  setSpeaking(speaking: boolean): void;
  setMicLevel(level: number): void;
  start(host: HostClient, context: { workspaceId?: string; sessionId?: string }): Promise<void>;
  stop(host: HostClient): Promise<void>;
  setCapture(
    host: HostClient,
    mode: AssistantCaptureMode,
    targetId?: string,
  ): Promise<void>;
  syncContext(
    host: HostClient,
    context: { workspaceId?: string; sessionId?: string },
  ): Promise<void>;
  sendText(host: HostClient, text: string): Promise<void>;
  clearMessages(): void;
  applyUpdate(update: AssistantUpdate): void;
  setMode(host: HostClient, mode: AssistantMode): Promise<void>;
  setConfig(host: HostClient, config: AssistantConfigUpdate): Promise<void>;
  runTask(host: HostClient, text: string): Promise<void>;
  stopTask(host: HostClient): Promise<void>;
  confirmReply(host: HostClient, confirmId: string, approved: boolean): Promise<void>;
  startPushToTalk(): Promise<void>;
  stopPushToTalk(host: HostClient): Promise<string | null>;
  cancelPushToTalk(): void;
}

let msgSeq = 0;
function nextMsgId(): string {
  msgSeq += 1;
  return `ast-${Date.now().toString(36)}-${msgSeq}`;
}

function revokePreviewUrl(url: string | null): void {
  if (url && typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
    URL.revokeObjectURL(url);
  }
}

function createBlobUrl(mimeType: string, base64: string): string | null {
  if (typeof URL === "undefined" || typeof URL.createObjectURL !== "function") return null;
  try {
    const bytes = base64ToUint8(base64);
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const blob = new Blob([copy], { type: mimeType || "image/png" });
    return URL.createObjectURL(blob);
  } catch {
    return null;
  }
}

function mergeTranscript(
  messages: AssistantMessage[],
  kind: "user" | "assistant",
  delta: string,
  finished: boolean,
): AssistantMessage[] {
  const next = [...messages];
  const last = next[next.length - 1];
  if (last && last.kind === kind && last.streaming) {
    const mergedText = delta ? `${last.text}${delta}` : last.text;
    next[next.length - 1] = {
      ...last,
      text: mergedText,
      streaming: !finished,
    };
    return next;
  }
  if (!delta && finished) return next;
  next.push({
    id: nextMsgId(),
    kind,
    text: delta,
    streaming: !finished,
    timestamp: Date.now(),
  });
  return next.slice(-120);
}

function upsertToolMessage(
  messages: AssistantMessage[],
  callId: string,
  toolName: string,
  status: AssistantToolStatus,
  summary: string,
): AssistantMessage[] {
  const next = [...messages];
  const existingIndex = next.findIndex((m) => m.kind === "tool" && m.toolCallId === callId);
  if (existingIndex >= 0) {
    const existing = next[existingIndex];
    if (existing) {
      next[existingIndex] = {
        ...existing,
        text: summary,
        toolStatus: status,
      };
    }
  } else {
    next.push({
      id: nextMsgId(),
      kind: "tool",
      text: summary,
      toolCallId: callId,
      toolName,
      toolStatus: status,
      timestamp: Date.now(),
    });
  }
  return next.slice(-120);
}

export const useAssistantStore = create<AssistantStoreState>()((set, get) => ({
  state: "idle",
  modelId: "gemini-4-live",
  voiceName: "Fola",
  hasGeminiKey: false,
  error: null,
  captureMode: "off",
  captureTargetId: null,
  captureTargetTitle: null,
  screens: [],
  windows: [],
  loadingSources: false,
  previewUrl: null,
  previewSourceTitle: null,
  previewWidth: 0,
  previewHeight: 0,
  micEnabled: true,
  speakerEnabled: true,
  speaking: false,
  micLevel: 0,
  messages: [],
  mode: "dry_run",
  plannerState: "idle",
  plannerDetail: null,
  plannerModel: "auto",
  decisionModel: "local",
  sttModel: null,
  tasks: [],
  pendingConfirms: [],
  recording: false,
  transcribing: false,

  async hydrate(host) {
    try {
      const status = await host.call("assistant/status", {});
      set({
        state: status.state,
        modelId: status.model_id,
        voiceName: status.voice_name,
        hasGeminiKey: status.has_gemini_key,
        captureMode: status.capture_mode,
        captureTargetId: status.capture_target_id ?? null,
        captureTargetTitle: status.capture_target_title ?? null,
        error: status.error ?? null,
        mode: status.mode,
        plannerState: status.planner_state,
        plannerDetail: status.planner_detail ?? null,
        plannerModel: status.planner_model,
        decisionModel: status.decision_model,
        sttModel: status.stt_model ?? null,
        tasks: status.tasks,
      });
    } catch {
      // Host may not be ready yet.
    }
  },

  async refreshSources(host) {
    set({ loadingSources: true });
    try {
      const result = await host.call("assistant/list_sources", {});
      set({
        screens: result.screens,
        windows: result.windows,
        loadingSources: false,
      });
    } catch {
      set({ loadingSources: false });
    }
  },

  setModelId(modelId) {
    set({ modelId });
  },

  setVoiceName(voiceName) {
    set({ voiceName });
  },

  setMicEnabled(enabled) {
    liveAudioEngine.setMicMuted(!enabled);
    set({ micEnabled: enabled, ...(!enabled ? { micLevel: 0 } : {}) });
  },

  setSpeakerEnabled(enabled) {
    liveAudioEngine.setSpeakerMuted(!enabled);
    set({ speakerEnabled: enabled, ...(!enabled ? { speaking: false } : {}) });
  },

  setSpeaking(speaking) {
    set({ speaking });
  },

  setMicLevel(micLevel) {
    set({ micLevel });
  },

  async start(host, context) {
    const current = get();
    set({ state: "connecting", error: null });
    liveAudioEngine.setOnSpeakingChange((speaking) => {
      useAssistantStore.getState().setSpeaking(speaking);
    });
    liveAudioEngine.setMicMuted(!current.micEnabled);
    liveAudioEngine.setSpeakerMuted(!current.speakerEnabled);

    try {
      const result = await host.call("assistant/start", {
        model_id: current.modelId,
        voice_name: current.voiceName,
        capture_mode: current.captureMode,
        ...(current.captureTargetId ? { capture_target_id: current.captureTargetId } : {}),
        ...(context.workspaceId ? { workspace_id: context.workspaceId } : {}),
        ...(context.sessionId ? { session_id: context.sessionId } : {}),
      });
      set({
        state: result.state,
        modelId: result.model_id,
        voiceName: result.voice_name,
        hasGeminiKey: true,
        error: null,
      });

      if (result.state !== "connected") {
        return;
      }

      // Start microphone capture; if mic permission fails, keep session alive for text + screen + audio out.
      try {
        await liveAudioEngine.startMic({
          onChunk: (pcm16kBase64) => {
            if (useAssistantStore.getState().state !== "connected") return;
            void host.call("assistant/send_audio", { pcm16k_base64: pcm16kBase64 }).catch(() => {});
          },
          onLevel: (level) => {
            useAssistantStore.getState().setMicLevel(level);
          },
        });
      } catch (micErr) {
        set({
          micEnabled: false,
          micLevel: 0,
          error:
            micErr instanceof Error
              ? `Không bật được micro (vẫn dùng được chat & chia sẻ màn hình): ${micErr.message}`
              : "Không bật được micro.",
        });
      }
    } catch (err) {
      liveAudioEngine.stopMic();
      liveAudioEngine.interrupt();
      set({
        state: "error",
        error: err instanceof Error ? err.message : String(err),
      });
    }
  },

  async stop(host) {
    liveAudioEngine.stopMic();
    liveAudioEngine.interrupt();
    set({ micLevel: 0, speaking: false });
    try {
      await host.call("assistant/stop", {});
    } finally {
      set({ state: "idle", error: null });
    }
  },

  async setCapture(host, mode, targetId) {
    try {
      const res = await host.call("assistant/set_capture", {
        mode,
        ...(targetId ? { target_id: targetId } : {}),
      });
      const prevUrl = get().previewUrl;
      if (mode === "off") {
        revokePreviewUrl(prevUrl);
      }
      set({
        captureMode: res.capture_mode,
        captureTargetId: res.capture_target_id ?? null,
        captureTargetTitle: res.capture_target_title ?? null,
        ...(mode === "off"
          ? { previewUrl: null, previewSourceTitle: null, previewWidth: 0, previewHeight: 0 }
          : {}),
      });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async syncContext(host, context) {
    try {
      await host.call("assistant/set_context", {
        ...(context.workspaceId ? { workspace_id: context.workspaceId } : {}),
        ...(context.sessionId ? { session_id: context.sessionId } : {}),
      });
    } catch {
      // Non-fatal background context sync.
    }
  },

  async sendText(host, text) {
    const trimmed = text.trim();
    if (!trimmed) return;
    set((state) => ({
      messages: [
        ...state.messages.map((m) => (m.streaming ? { ...m, streaming: false } : m)),
        {
          id: nextMsgId(),
          kind: "user" as const,
          text: trimmed,
          streaming: false,
          timestamp: Date.now(),
        },
      ].slice(-120),
    }));
    try {
      await host.call("assistant/send_text", { text: trimmed });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  clearMessages() {
    set({ messages: [], pendingConfirms: [] });
  },

  applyUpdate(update) {
    switch (update.type) {
      case "state_changed": {
        if (update.state === "idle" || update.state === "error") {
          liveAudioEngine.stopMic();
          liveAudioEngine.interrupt();
        }
        set({
          state: update.state,
          modelId: update.model_id,
          voiceName: update.voice_name,
          captureMode: update.capture_mode,
          captureTargetId: update.capture_target_id ?? null,
          captureTargetTitle: update.capture_target_title ?? null,
          error: update.error ?? null,
          ...(update.state === "idle" || update.state === "error"
            ? { micLevel: 0, speaking: false }
            : {}),
        });
        return;
      }
      case "audio_chunk": {
        liveAudioEngine.enqueuePcm24k(update.pcm24k_base64);
        return;
      }
      case "interrupted": {
        liveAudioEngine.interrupt();
        set((state) => ({
          speaking: false,
          messages: state.messages.map((m) => (m.streaming ? { ...m, streaming: false } : m)),
        }));
        return;
      }
      case "input_transcript": {
        set((state) => ({
          messages: mergeTranscript(state.messages, "user", update.text, update.finished),
        }));
        return;
      }
      case "output_transcript": {
        set((state) => ({
          messages: mergeTranscript(state.messages, "assistant", update.text, update.finished),
        }));
        return;
      }
      case "turn_complete": {
        set((state) => ({
          messages: state.messages.map((m) => (m.streaming ? { ...m, streaming: false } : m)),
        }));
        return;
      }
      case "screen_frame": {
        const nextUrl = createBlobUrl(update.mime_type, update.data_base64);
        if (!nextUrl) return;
        const prevUrl = get().previewUrl;
        revokePreviewUrl(prevUrl);
        set({
          previewUrl: nextUrl,
          previewSourceTitle: update.source_title,
          previewWidth: Number(update.width),
          previewHeight: Number(update.height),
        });
        return;
      }
      case "tool_activity": {
        set((state) => ({
          messages: upsertToolMessage(
            state.messages,
            update.call_id,
            update.name,
            update.status,
            update.summary,
          ),
        }));
        return;
      }
      case "grounding_sources": {
        if (update.sources.length === 0) return;
        set((state) => ({
          messages: [
            ...state.messages,
            {
              id: nextMsgId(),
              kind: "sources" as const,
              text: "Nguồn tra cứu",
              sources: update.sources,
              timestamp: Date.now(),
            },
          ].slice(-120),
        }));
        return;
      }
      case "mode_changed": {
        set({ mode: update.mode });
        return;
      }
      case "planner_state": {
        const terminal =
          update.state === "done" || update.state === "stopped" || update.state === "error" || update.state === "idle";
        set({
          plannerState: update.state,
          plannerDetail: update.detail ?? null,
          ...(terminal ? { pendingConfirms: [] } : {}),
        });
        return;
      }
      case "confirm_request": {
        set((state) => {
          const risk = Number(update.risk);
          if (state.pendingConfirms.some((item) => item.confirmId === update.confirm_id)) {
            return {};
          }
          return {
            pendingConfirms: [
              ...state.pendingConfirms,
              {
                confirmId: update.confirm_id,
                line: update.line,
                reason: update.reason,
                risk: Number.isFinite(risk) ? risk : 0,
              },
            ],
          };
        });
        return;
      }
      case "confirm_resolved": {
        set((state) => ({
          pendingConfirms: state.pendingConfirms.filter(
            (item) => item.confirmId !== update.confirm_id,
          ),
        }));
        return;
      }
      case "command_activity": {
        set((state) => ({
          messages: upsertToolMessage(
            state.messages,
            update.call_id,
            update.line,
            update.status,
            update.summary,
          ),
        }));
        return;
      }
      case "task_list": {
        set({ tasks: update.tasks });
        return;
      }
    }
  },

  async setMode(host, mode) {
    set({ error: null });
    try {
      const res = await host.call("assistant/set_mode", { mode });
      set({ mode: res.mode });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async setConfig(host, config) {
    set({ error: null });
    try {
      const res = await host.call("assistant/set_config", config);
      set({
        plannerModel: res.planner_model,
        decisionModel: res.decision_model,
        sttModel: res.stt_model ?? null,
      });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async runTask(host, text) {
    const trimmed = text.trim();
    if (!trimmed) return;
    set((state) => ({
      error: null,
      messages: [
        ...state.messages.map((m) => (m.streaming ? { ...m, streaming: false } : m)),
        {
          id: nextMsgId(),
          kind: "user" as const,
          text: trimmed,
          streaming: false,
          timestamp: Date.now(),
        },
      ].slice(-120),
    }));
    try {
      const res = await host.call("assistant/run_task", { text: trimmed });
      set((state) => {
        const exists = state.tasks.some((task) => task.id === res.task.id);
        return {
          tasks: exists
            ? state.tasks.map((task) =>
                task.id === res.task.id
                  ? res.task
                  : task.status === "active"
                    ? { ...task, status: "queued" as const }
                    : task,
              )
            : [
                ...state.tasks.map((task) =>
                  task.status === "active" ? { ...task, status: "queued" as const } : task,
                ),
                res.task,
              ],
        };
      });
    } catch (err) {
      set({
        error: err instanceof Error ? err.message : String(err),
      });
    }
  },

  async stopTask(host) {
    set({ pendingConfirms: [] });
    try {
      const res = await host.call("assistant/stop_task", {});
      set({ plannerState: res.state });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async confirmReply(host, confirmId, approved) {
    set((state) => ({
      pendingConfirms: state.pendingConfirms.filter((item) => item.confirmId !== confirmId),
    }));
    try {
      await host.call("assistant/confirm_reply", { confirm_id: confirmId, approved });
    } catch (err) {
      set({ error: err instanceof Error ? err.message : String(err) });
    }
  },

  async startPushToTalk() {
    if (get().recording) return;
    set({ error: null });
    try {
      await pushToTalkRecorder.start((level) => {
        useAssistantStore.getState().setMicLevel(level);
      });
      set({ recording: true });
    } catch (err) {
      set({
        recording: false,
        error: err instanceof Error ? err.message : String(err),
      });
    }
  },

  async stopPushToTalk(host) {
    if (!get().recording) return null;
    const pcm = pushToTalkRecorder.stop();
    set({ recording: false, micLevel: 0, transcribing: true, error: null });
    if (!pcm) {
      set({ transcribing: false });
      return null;
    }
    try {
      const res = await host.call("assistant/transcribe", { pcm16k_base64: pcm });
      const text = res.text.trim();
      set({ transcribing: false });
      if (!text) return null;
      await get().runTask(host, text);
      return text;
    } catch (err) {
      set({
        transcribing: false,
        error: err instanceof Error ? err.message : String(err),
      });
      return null;
    }
  },

  cancelPushToTalk() {
    pushToTalkRecorder.cancel();
    set({ recording: false, micLevel: 0 });
  },
}));
