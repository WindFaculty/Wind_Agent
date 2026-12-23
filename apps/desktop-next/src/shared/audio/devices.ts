/** Sound in and out of a call. The host's stream is 16-bit mono PCM: 16 kHz in, 24 kHz out. */
export interface Closable {
  close(): void;
}
export interface Line extends Closable {
  send(chunk: ArrayBuffer): void;
}
export interface Speaker extends Closable {
  play(chunk: ArrayBuffer): void;
  /** Drops what was not heard yet. */
  flush(): void;
}
export interface AudioDevices {
  microphone(deviceId: string | undefined, onChunk: (chunk: ArrayBuffer) => void): Promise<Closable>;
  line(url: string, onChunk: (chunk: ArrayBuffer) => void): Line;
  speaker(): Speaker;
}

const REFUSED: Record<string, string> = {
  NotAllowedError: "Chưa được dùng micro. Mở Cài đặt của Windows, mục Quyền riêng tư và bảo mật, rồi cho phép Micro.",
  NotFoundError: "Không tìm thấy micro nào.",
  NotReadableError: "Ứng dụng khác đang giữ micro.",
  OverconstrainedError: "Micro đã chọn không còn cắm vào máy. Chọn micro khác trong Cài đặt.",
};

const webAudio: AudioDevices = {
  async microphone(deviceId, onChunk) {
    const stream = await navigator.mediaDevices
      .getUserMedia({
        audio: {
          channelCount: 1,
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
          ...(deviceId !== undefined && { deviceId: { exact: deviceId } }),
        },
      })
      .catch((error: unknown) => {
        const name = error instanceof DOMException ? error.name : "";
        throw new Error(REFUSED[name] ?? "Không mở được micro.", { cause: error });
      });
    const context = new AudioContext({ sampleRate: 16_000 });
    const close = () => {
      for (const track of stream.getTracks()) track.stop();
      void context.close();
    };
    try {
      await context.audioWorklet.addModule("./microphone.js");
      const tap = new AudioWorkletNode(context, "microphone", { numberOfOutputs: 0 });
      tap.port.onmessage = ({ data }: MessageEvent<ArrayBuffer>) => onChunk(data);
      context.createMediaStreamSource(stream).connect(tap);
      await context.resume();
    } catch (error) {
      close();
      throw error;
    }
    return { close };
  },

  line(url, onChunk) {
    const socket = new WebSocket(url);
    socket.binaryType = "arraybuffer";
    socket.onmessage = ({ data }: MessageEvent<unknown>) => {
      if (data instanceof ArrayBuffer) onChunk(data);
    };
    return {
      // Sound from before the line is up is of no use later.
      send: (chunk) => {
        if (socket.readyState === WebSocket.OPEN) socket.send(chunk);
      },
      close: () => socket.close(),
    };
  },

  speaker() {
    const context = new AudioContext({ sampleRate: 24_000 });
    const playing = new Set<AudioBufferSourceNode>();
    let next = 0;
    return {
      play(chunk) {
        const samples = Float32Array.from(new Int16Array(chunk, 0, chunk.byteLength >> 1), (sample) => sample / 0x8000);
        if (samples.length === 0) return;
        const buffer = context.createBuffer(1, samples.length, context.sampleRate);
        buffer.copyToChannel(samples, 0);
        const source = context.createBufferSource();
        source.buffer = buffer;
        source.connect(context.destination);
        source.onended = () => playing.delete(source);
        playing.add(source);
        next = Math.max(next, context.currentTime + 0.02);
        source.start(next);
        next += buffer.duration;
      },
      flush() {
        for (const source of playing) source.stop();
        playing.clear();
        next = 0;
      },
      close: () => void context.close(),
    };
  },
};

/** For a host that has no sound: asks for no microphone and opens no line. */
export const silence: AudioDevices = {
  microphone: () => Promise.resolve({ close() {} }),
  line: () => ({ send() {}, close() {} }),
  speaker: () => ({ play() {}, flush() {}, close() {} }),
};

let devices = webAudio;
export const audioDevices = (): AudioDevices => devices;
export function setAudioDevices(next: AudioDevices): void {
  devices = next;
}
