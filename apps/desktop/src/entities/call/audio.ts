import type { AudioDevices, Closable, Line, Speaker } from "@/shared/audio/devices";
import type { Calls } from "./model";

/**
 * One microphone for every call: it is heard only by the call that is active,
 * and by nobody while it is off. A paused call keeps its line and stays silent.
 */
export class CallAudio {
  private readonly lines = new Map<string, Line>();
  private microphone: Closable | undefined;
  private speaker: Speaker | undefined;
  private active: string | undefined;
  private muted = false;

  constructor(private readonly devices: () => AudioDevices) {}

  /** Fails when the user or the computer refuses the microphone. */
  async open(deviceId?: string): Promise<void> {
    if (this.microphone) return;
    this.microphone = await this.devices().microphone(deviceId, (chunk) => {
      if (!this.muted && this.active !== undefined) this.lines.get(this.active)?.send(chunk);
    });
    this.speaker = this.devices().speaker();
  }

  join(callId: string, url: string): void {
    this.lines.get(callId)?.close();
    const line = this.devices().line(url, (chunk) => {
      if (callId === this.active) this.speaker?.play(chunk);
    });
    this.lines.set(callId, line);
    this.active = callId;
  }

  follow({ active, paused }: Calls): void {
    if (active?.call_id !== this.active) this.speaker?.flush();
    this.active = active?.call_id;
    for (const [callId, line] of this.lines) {
      if (callId === active?.call_id || callId === paused?.call_id) continue;
      line.close();
      this.lines.delete(callId);
    }
    if (!active && !paused) this.close();
  }

  mute(muted: boolean): void {
    this.muted = muted;
  }

  flush(): void {
    this.speaker?.flush();
  }

  close(): void {
    this.microphone?.close();
    this.speaker?.close();
    this.microphone = undefined;
    this.speaker = undefined;
  }
}
