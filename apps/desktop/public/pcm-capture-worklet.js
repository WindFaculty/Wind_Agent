// AudioWorkletProcessor served from `'self'` (CSP compliant).
// Resamples hardware mic stream (e.g. 48 kHz) to 16 kHz mono Int16 PCM chunks (~100 ms each).

class PcmCaptureWorklet extends AudioWorkletProcessor {
  constructor() {
    super();
    this._targetRate = 16000;
    this._chunkSamples = 1600; // 100 ms at 16 kHz
    this._buffer = new Int16Array(this._chunkSamples);
    this._offset = 0;
    this._resampleCursor = 0;
  }

  process(inputs) {
    const input = inputs[0];
    if (!input || input.length === 0) return true;
    const channel = input[0];
    if (!channel || channel.length === 0) return true;

    const ratio = sampleRate / this._targetRate;
    let sumSq = 0;
    for (let i = 0; i < channel.length; i += 1) {
      sumSq += channel[i] * channel[i];
    }
    const rms = Math.sqrt(sumSq / channel.length);

    while (this._resampleCursor < channel.length) {
      const idx = Math.floor(this._resampleCursor);
      const sample = Math.max(-1, Math.min(1, channel[idx] || 0));
      this._buffer[this._offset] = sample < 0 ? sample * 0x8000 : sample * 0x7fff;
      this._offset += 1;
      if (this._offset >= this._chunkSamples) {
        const out = new Int16Array(this._buffer);
        this.port.postMessage(
          { type: "chunk", pcm: out.buffer, level: rms },
          [out.buffer],
        );
        this._offset = 0;
      }
      this._resampleCursor += ratio;
    }
    this._resampleCursor -= channel.length;
    return true;
  }
}

registerProcessor("pcm-capture-worklet", PcmCaptureWorklet);
