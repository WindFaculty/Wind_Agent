// Runs on the audio thread: gathers 40 ms of 16 kHz sound and hands it over as 16-bit samples.
const SAMPLES = 640;

registerProcessor(
  "microphone",
  class extends AudioWorkletProcessor {
    chunk = new Int16Array(SAMPLES);
    at = 0;

    process([input]) {
      for (const sample of input[0] ?? []) {
        this.chunk[this.at++] = Math.max(-1, Math.min(1, sample)) * 0x7fff;
        if (this.at < SAMPLES) continue;
        this.port.postMessage(this.chunk.buffer, [this.chunk.buffer]);
        this.chunk = new Int16Array(SAMPLES);
        this.at = 0;
      }
      return true;
    }
  },
);
