/** Fixed start of the virtual clock, so that a run with one seed is repeatable. */
export const START_MS = Date.UTC(2026, 11, 24, 2, 0, 0);

interface Timer {
  due: number;
  order: number;
  run: () => void;
}

export type CancelTimer = () => void;

/**
 * Virtual time. It follows real time, scaled by `speed`, until `advance` is
 * called; from then on only `advance` moves it.
 */
export class Clock {
  private timers: Timer[] = [];
  private order = 0;
  private virtualMs = START_MS;
  private anchorReal = performance.now();
  private manual = false;
  private handle: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly speed: number) {}

  now(): number {
    if (this.manual) return this.virtualMs;
    return Math.floor(this.virtualMs + (performance.now() - this.anchorReal) * this.speed);
  }

  schedule(delayMs: number, run: () => void): CancelTimer {
    const timer: Timer = { due: this.now() + delayMs, order: this.order++, run };
    let index = this.timers.length;
    while (index > 0 && (this.timers[index - 1] as Timer).due > timer.due) index--;
    this.timers.splice(index, 0, timer);
    this.arm();
    return () => {
      const at = this.timers.indexOf(timer);
      if (at >= 0) this.timers.splice(at, 1);
    };
  }

  /** Runs everything due within the next `ms`, including work that this work schedules. */
  advance(ms: number): void {
    if (!this.manual) {
      // Stays at the fixed start: a seeded run must not depend on how long
      // building the host took in real time.
      this.manual = true;
      clearTimeout(this.handle);
    }
    const end = this.virtualMs + ms;
    for (let next = this.timers[0]; next && next.due <= end; next = this.timers[0]) {
      this.timers.shift();
      this.virtualMs = Math.max(this.virtualMs, next.due);
      next.run();
    }
    this.virtualMs = end;
  }

  private arm(): void {
    if (this.manual) return;
    clearTimeout(this.handle);
    const next = this.timers[0];
    if (!next) return;
    this.handle = setTimeout(
      () => {
        while (!this.manual && this.timers[0] && this.timers[0].due <= this.now()) {
          this.timers.shift()?.run();
        }
        this.arm();
      },
      Math.max(0, (next.due - this.now()) / this.speed),
    );
  }
}

/** Small seeded generator (mulberry32). */
export function seededRandom(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let mixed = Math.imul(state ^ (state >>> 15), state | 1);
    mixed ^= mixed + Math.imul(mixed ^ (mixed >>> 7), mixed | 61);
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}
