import type { BlobReadParams, BlobReadResult } from "../../generated/protocol";

export type BlobReadFn = (params: BlobReadParams) => Promise<BlobReadResult>;

export const FRAME_MAX_FPS = 4;
export const FRAME_MIN_INTERVAL_MS = 1000 / FRAME_MAX_FPS;
const FRAME_CHUNK_BYTES = 512 * 1024;

export interface FrameLoaderOptions {
  readBlob: BlobReadFn;
  onUrl: (url: string | null, ref: string | null) => void;
  onError?: (error: unknown) => void;
  minIntervalMs?: number;
  createObjectUrl?: (blob: Blob) => string;
  revokeObjectUrl?: (url: string) => void;
  now?: () => number;
  schedule?: (fn: () => void, delayMs: number) => ReturnType<typeof setTimeout>;
  cancelSchedule?: (handle: ReturnType<typeof setTimeout>) => void;
}

export function base64ToBytes(base64: string): Uint8Array<ArrayBuffer> {
  const clean = base64.replace(/\s+/g, "");
  const binary = atob(clean);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

export function inferImageMime(bytes: Uint8Array): string {
  if (bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0xd8) {
    return "image/jpeg";
  }
  if (
    bytes.length >= 4 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47
  ) {
    return "image/png";
  }
  if (bytes.length >= 4 && bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46) {
    return "image/webp";
  }
  return "image/jpeg";
}

function concatChunks(chunks: Uint8Array[]): Uint8Array<ArrayBuffer> {
  if (chunks.length === 1 && chunks[0]?.buffer instanceof ArrayBuffer) {
    return chunks[0] as Uint8Array<ArrayBuffer>;
  }
  const total = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
  const buffer = new ArrayBuffer(total);
  const out = new Uint8Array(buffer);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

async function readBinaryBlob(readBlob: BlobReadFn, ref: string): Promise<Uint8Array<ArrayBuffer>> {
  const chunks: Uint8Array[] = [];
  let offset = 0;
  let total = Infinity;
  while (offset < total) {
    const result = await readBlob({
      ref,
      offset,
      len: FRAME_CHUNK_BYTES,
      encoding: "base64",
    });
    const chunk = base64ToBytes(result.content);
    chunks.push(chunk);
    total = Number(result.total_len);
    if (chunk.length === 0) break;
    offset += chunk.length;
  }
  return concatChunks(chunks);
}

/**
 * Loads browser screencast frames via `blob/read` (`base64`) into `blob:` URLs.
 * Enforces single-in-flight fetching, `<= 4 fps` rate capping, and revokes old URLs.
 */
export class FrameLoader {
  private readonly readBlob: BlobReadFn;
  private readonly onUrl: (url: string | null, ref: string | null) => void;
  private readonly onError?: (error: unknown) => void;
  private readonly minIntervalMs: number;
  private readonly createObjectUrl: (blob: Blob) => string;
  private readonly revokeObjectUrl: (url: string) => void;
  private readonly now: () => number;
  private readonly schedule: (fn: () => void, delayMs: number) => ReturnType<typeof setTimeout>;
  private readonly cancelSchedule: (handle: ReturnType<typeof setTimeout>) => void;

  private disposed = false;
  private inFlight = false;
  private activeRef: string | null = null;
  private pendingRef: string | null = null;
  private lastLoadedRef: string | null = null;
  private currentUrl: string | null = null;
  private lastFetchStartedAt: number | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(options: FrameLoaderOptions) {
    this.readBlob = options.readBlob;
    this.onUrl = options.onUrl;
    this.onError = options.onError;
    this.minIntervalMs = options.minIntervalMs ?? FRAME_MIN_INTERVAL_MS;
    this.createObjectUrl = options.createObjectUrl ?? ((blob) => URL.createObjectURL(blob));
    this.revokeObjectUrl = options.revokeObjectUrl ?? ((url) => URL.revokeObjectURL(url));
    this.now = options.now ?? (() => Date.now());
    this.schedule = options.schedule ?? ((fn, delay) => setTimeout(fn, delay));
    this.cancelSchedule = options.cancelSchedule ?? ((handle) => clearTimeout(handle));
  }

  requestFrame(ref: string | undefined): void {
    if (this.disposed) return;
    if (!ref) {
      this.clearFrame();
      return;
    }
    if (ref === this.activeRef || (ref === this.lastLoadedRef && this.pendingRef === null)) {
      return;
    }
    this.pendingRef = ref;
    this.pump();
  }

  clearFrame(): void {
    this.pendingRef = null;
    this.lastLoadedRef = null;
    if (this.timer !== null) {
      this.cancelSchedule(this.timer);
      this.timer = null;
    }
    const previous = this.currentUrl;
    this.currentUrl = null;
    if (!this.disposed) this.onUrl(null, null);
    if (previous !== null) this.revokeObjectUrl(previous);
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.pendingRef = null;
    this.activeRef = null;
    if (this.timer !== null) {
      this.cancelSchedule(this.timer);
      this.timer = null;
    }
    const previous = this.currentUrl;
    this.currentUrl = null;
    if (previous !== null) this.revokeObjectUrl(previous);
  }

  private pump(): void {
    if (this.disposed || this.inFlight || this.pendingRef === null) return;
    if (this.lastFetchStartedAt !== null && this.minIntervalMs > 0) {
      const elapsed = this.now() - this.lastFetchStartedAt;
      if (elapsed < this.minIntervalMs) {
        if (this.timer === null) {
          this.timer = this.schedule(() => {
            this.timer = null;
            this.pump();
          }, this.minIntervalMs - elapsed);
        }
        return;
      }
    }

    if (this.timer !== null) {
      this.cancelSchedule(this.timer);
      this.timer = null;
    }

    const ref = this.pendingRef;
    this.pendingRef = null;
    this.activeRef = ref;
    this.inFlight = true;
    this.lastFetchStartedAt = this.now();

    void this.fetchAndPublish(ref);
  }

  private async fetchAndPublish(ref: string): Promise<void> {
    try {
      const bytes = await readBinaryBlob(this.readBlob, ref);
      if (this.disposed) return;
      const mime = inferImageMime(bytes);
      const blob = new Blob([bytes], { type: mime });
      const nextUrl = this.createObjectUrl(blob);
      if (this.disposed) {
        this.revokeObjectUrl(nextUrl);
        return;
      }
      const previous = this.currentUrl;
      this.currentUrl = nextUrl;
      this.lastLoadedRef = ref;
      this.onUrl(nextUrl, ref);
      if (previous !== null) this.revokeObjectUrl(previous);
    } catch (error) {
      if (!this.disposed) this.onError?.(error);
    } finally {
      this.inFlight = false;
      this.activeRef = null;
      if (!this.disposed && this.pendingRef !== null) {
        this.pump();
      }
    }
  }
}
