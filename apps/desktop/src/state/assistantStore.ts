import { create } from "zustand";
import type {
  AssistantCaptureMode,
  AssistantScreenSource,
  AssistantSource,
  AssistantState,
  AssistantToolStatus,
  AssistantUpdate,
  AssistantWindowSource,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";
import { base64ToUint8, liveAudioEngine } from "../features/assistant/audioEngine";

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
    set({ messages: [] });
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
        set((state) => {
          const next = [...state.messages];
          const existingIndex = next.findIndex(
            (m) => m.kind === "tool" && m.toolCallId === update.call_id,
          );
          if (existingIndex >= 0) {
            const existing = next[existingIndex];
            if (existing) {
              next[existingIndex] = {
                ...existing,
                text: update.summary,
                toolStatus: update.status,
              };
            }
          } else {
            next.push({
              id: nextMsgId(),
              kind: "tool",
              text: update.summary,
              toolCallId: update.call_id,
              toolName: update.name,
              toolStatus: update.status,
              timestamp: Date.now(),
            });
          }
          return { messages: next.slice(-120) };
        });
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
    }
  },
}));
