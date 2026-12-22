/**
 * Real-time microphone capture (16 kHz mono PCM) and assistant voice playback
 * (24 kHz mono PCM) for the Gemini 4 Live Virtual Assistant.
 */

export function base64ToUint8(base64: string): Uint8Array {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function uint8ToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    const slice = bytes.subarray(i, i + chunk);
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

/** Converts little-endian 16-bit signed PCM bytes into WebAudio Float32 samples [-1, 1]. */
export function pcm16LeToFloat32(bytes: Uint8Array): Float32Array {
  const sampleCount = Math.floor(bytes.byteLength / 2);
  const view = new DataView(bytes.buffer, bytes.byteOffset, sampleCount * 2);
  const out = new Float32Array(sampleCount);
  for (let i = 0; i < sampleCount; i += 1) {
    const sample = view.getInt16(i * 2, true);
    out[i] = sample < 0 ? sample / 0x8000 : sample / 0x7fff;
  }
  return out;
}

/** Downsamples a Float32 buffer to 16 kHz little-endian 16-bit signed PCM bytes. */
export function downsampleFloat32ToPcm16(
  input: Float32Array,
  inputRate: number,
  targetRate = 16000,
): Uint8Array {
  if (input.length === 0 || inputRate <= 0) return new Uint8Array(0);
  const ratio = inputRate / targetRate;
  const outLength = Math.max(1, Math.floor(input.length / ratio));
  const out = new Int16Array(outLength);
  for (let i = 0; i < outLength; i += 1) {
    const idx = Math.min(input.length - 1, Math.floor(i * ratio));
    const sample = Math.max(-1, Math.min(1, input[idx] ?? 0));
    out[i] = sample < 0 ? Math.round(sample * 0x8000) : Math.round(sample * 0x7fff);
  }
  return new Uint8Array(out.buffer);
}

export interface MicCallbacks {
  onChunk: (pcm16kBase64: string) => void;
  onLevel: (level: number) => void;
}

export class LiveAudioEngine {
  private captureCtx: AudioContext | null = null;
  private micStream: MediaStream | null = null;
  private workletNode: AudioWorkletNode | null = null;
  private fallbackNode: ScriptProcessorNode | null = null;
  private micMuted = false;

  private playbackCtx: AudioContext | null = null;
  private speakerMuted = false;
  private nextPlayTime = 0;
  private activeSources = new Set<AudioBufferSourceNode>();
  private onSpeakingChange: ((speaking: boolean) => void) | null = null;

  setOnSpeakingChange(cb: ((speaking: boolean) => void) | null): void {
    this.onSpeakingChange = cb;
  }

  setMicMuted(muted: boolean): void {
    this.micMuted = muted;
  }

  setSpeakerMuted(muted: boolean): void {
    this.speakerMuted = muted;
    if (muted) this.interrupt();
  }

  async startMic(callbacks: MicCallbacks): Promise<void> {
    this.stopMic();
    if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
      throw new Error("Trình duyệt/WebView hiện tại không hỗ trợ truy cập micro.");
    }
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        channelCount: 1,
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      },
    });
    this.micStream = stream;

    const AudioCtx = window.AudioContext;
    const ctx = new AudioCtx();
    this.captureCtx = ctx;
    if (ctx.state === "suspended") {
      await ctx.resume();
    }
    const source = ctx.createMediaStreamSource(stream);

    if (ctx.audioWorklet) {
      try {
        await ctx.audioWorklet.addModule("/pcm-capture-worklet.js");
        const node = new AudioWorkletNode(ctx, "pcm-capture-worklet");
        node.port.onmessage = (event: MessageEvent<{ type: string; pcm: ArrayBuffer; level: number }>) => {
          if (event.data?.type !== "chunk") return;
          if (this.micMuted) {
            callbacks.onLevel(0);
            return;
          }
          callbacks.onLevel(Math.min(1, (event.data.level ?? 0) * 4));
          const bytes = new Uint8Array(event.data.pcm);
          callbacks.onChunk(uint8ToBase64(bytes));
        };
        source.connect(node);
        // Connect silently to destination so WebView2 keeps the worklet clocked without echo.
        const silentGain = ctx.createGain();
        silentGain.gain.value = 0;
        node.connect(silentGain);
        silentGain.connect(ctx.destination);
        this.workletNode = node;
        return;
      } catch {
        // Fall through to ScriptProcessorNode fallback if worklet module cannot load.
      }
    }

    const processor = ctx.createScriptProcessor(4096, 1, 1);
    processor.onaudioprocess = (event) => {
      if (this.micMuted) {
        callbacks.onLevel(0);
        return;
      }
      const input = event.inputBuffer.getChannelData(0);
      let sumSq = 0;
      for (let i = 0; i < input.length; i += 1) {
        const sample = input[i] ?? 0;
        sumSq += sample * sample;
      }
      callbacks.onLevel(Math.min(1, Math.sqrt(sumSq / Math.max(1, input.length)) * 4));
      const pcm = downsampleFloat32ToPcm16(input, ctx.sampleRate, 16000);
      if (pcm.byteLength > 0) {
        callbacks.onChunk(uint8ToBase64(pcm));
      }
    };
    const silentGain = ctx.createGain();
    silentGain.gain.value = 0;
    source.connect(processor);
    processor.connect(silentGain);
    silentGain.connect(ctx.destination);
    this.fallbackNode = processor;
  }

  stopMic(): void {
    if (this.workletNode) {
      this.workletNode.port.onmessage = null;
      this.workletNode.disconnect();
      this.workletNode = null;
    }
    if (this.fallbackNode) {
      this.fallbackNode.onaudioprocess = null;
      this.fallbackNode.disconnect();
      this.fallbackNode = null;
    }
    if (this.micStream) {
      for (const track of this.micStream.getTracks()) {
        track.stop();
      }
      this.micStream = null;
    }
    if (this.captureCtx) {
      void this.captureCtx.close().catch(() => {});
      this.captureCtx = null;
    }
  }

  enqueuePcm24k(base64: string): void {
    if (this.speakerMuted || !base64) return;
    if (typeof window === "undefined" || typeof window.AudioContext === "undefined") return;
    if (!this.playbackCtx || this.playbackCtx.state === "closed") {
      this.playbackCtx = new window.AudioContext({ sampleRate: 24000 });
      this.nextPlayTime = 0;
    }
    const ctx = this.playbackCtx;
    if (ctx.state === "suspended") {
      void ctx.resume().catch(() => {});
    }
    const bytes = base64ToUint8(base64);
    const samples = pcm16LeToFloat32(bytes);
    if (samples.length === 0) return;

    const buffer = ctx.createBuffer(1, samples.length, 24000);
    buffer.getChannelData(0).set(samples);
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(ctx.destination);

    const now = ctx.currentTime;
    const startAt = Math.max(now + 0.015, this.nextPlayTime);
    this.nextPlayTime = startAt + buffer.duration;

    this.activeSources.add(source);
    if (this.activeSources.size === 1) {
      this.onSpeakingChange?.(true);
    }
    source.onended = () => {
      this.activeSources.delete(source);
      if (this.activeSources.size === 0) {
        this.onSpeakingChange?.(false);
      }
    };
    source.start(startAt);
  }

  /** Immediately halts all queued/playing assistant audio (barge-in interruption). */
  interrupt(): void {
    for (const source of this.activeSources) {
      try {
        source.stop();
      } catch {
        // Already stopped.
      }
      source.disconnect();
    }
    this.activeSources.clear();
    if (this.playbackCtx) {
      this.nextPlayTime = this.playbackCtx.currentTime;
    } else {
      this.nextPlayTime = 0;
    }
    this.onSpeakingChange?.(false);
  }

  dispose(): void {
    this.stopMic();
    this.interrupt();
    if (this.playbackCtx) {
      void this.playbackCtx.close().catch(() => {});
      this.playbackCtx = null;
    }
  }
}

export const liveAudioEngine = new LiveAudioEngine();

/**
 * Push-to-talk recorder: captures microphone audio as 16 kHz mono PCM16 and
 * accumulates base64 chunks until `stop()` returns the full recording.
 */
export class PushToTalkRecorder {
  private stream: MediaStream | null = null;
  private ctx: AudioContext | null = null;
  private worklet: AudioWorkletNode | null = null;
  private processor: ScriptProcessorNode | null = null;
  private chunks: Uint8Array[] = [];
  private recording = false;
  private sessionToken = 0;

  get isRecording(): boolean {
    return this.recording;
  }

  async start(onLevel: (level: number) => void): Promise<void> {
    this.cancel();
    const token = this.sessionToken;
    if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
      throw new Error("Trình duyệt/WebView hiện tại không hỗ trợ truy cập micro.");
    }
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        channelCount: 1,
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      },
    });
    if (token !== this.sessionToken) {
      for (const track of stream.getTracks()) {
        track.stop();
      }
      return;
    }
    const AudioCtx = window.AudioContext;
    const ctx = new AudioCtx();
    if (ctx.state === "suspended") {
      await ctx.resume();
    }
    if (token !== this.sessionToken) {
      for (const track of stream.getTracks()) {
        track.stop();
      }
      void ctx.close().catch(() => {});
      return;
    }
    this.stream = stream;
    this.ctx = ctx;
    this.chunks = [];
    this.recording = true;
    const source = ctx.createMediaStreamSource(stream);
    const silentGain = ctx.createGain();
    silentGain.gain.value = 0;
    silentGain.connect(ctx.destination);

    const pushChunk = (pcm: Uint8Array) => {
      if (!this.recording || pcm.byteLength === 0) return;
      this.chunks.push(pcm);
    };

    if (ctx.audioWorklet) {
      try {
        await ctx.audioWorklet.addModule("/pcm-capture-worklet.js");
        const node = new AudioWorkletNode(ctx, "pcm-capture-worklet");
        node.port.onmessage = (
          event: MessageEvent<{ type: string; pcm: ArrayBuffer; level: number }>,
        ) => {
          if (event.data?.type !== "chunk") return;
          onLevel(Math.min(1, (event.data.level ?? 0) * 4));
          pushChunk(new Uint8Array(event.data.pcm));
        };
        source.connect(node);
        node.connect(silentGain);
        this.worklet = node;
        return;
      } catch {
        // Fall through to ScriptProcessorNode.
      }
    }

    const processor = ctx.createScriptProcessor(4096, 1, 1);
    processor.onaudioprocess = (event) => {
      const input = event.inputBuffer.getChannelData(0);
      let sumSq = 0;
      for (let i = 0; i < input.length; i += 1) {
        const sample = input[i] ?? 0;
        sumSq += sample * sample;
      }
      onLevel(Math.min(1, Math.sqrt(sumSq / Math.max(1, input.length)) * 4));
      pushChunk(downsampleFloat32ToPcm16(input, ctx.sampleRate, 16000));
    };
    source.connect(processor);
    processor.connect(silentGain);
    this.processor = processor;
  }

  /** Stops recording and returns the accumulated PCM16k as base64. */
  stop(): string {
    this.sessionToken += 1;
    const chunks = this.chunks;
    this.chunks = [];
    this.recording = false;
    this.release();
    const total = chunks.reduce((sum, chunk) => sum + chunk.byteLength, 0);
    const merged = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      merged.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return merged.byteLength > 0 ? uint8ToBase64(merged) : "";
  }

  /** Stops recording and discards the buffered audio. */
  cancel(): void {
    this.sessionToken += 1;
    this.chunks = [];
    this.recording = false;
    this.release();
  }

  private release(): void {
    if (this.worklet) {
      this.worklet.port.onmessage = null;
      this.worklet.disconnect();
      this.worklet = null;
    }
    if (this.processor) {
      this.processor.onaudioprocess = null;
      this.processor.disconnect();
      this.processor = null;
    }
    if (this.stream) {
      for (const track of this.stream.getTracks()) {
        track.stop();
      }
      this.stream = null;
    }
    if (this.ctx) {
      void this.ctx.close().catch(() => {});
      this.ctx = null;
    }
  }
}

export const pushToTalkRecorder = new PushToTalkRecorder();
