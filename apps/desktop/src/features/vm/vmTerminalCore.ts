// Logic terminal máy ảo (G6 agent-vm · P9): tách khỏi React và xterm để
// test được with RPC giả (offset tuyệt đối, poll, đóng, lỗi).

export type VmTerminalPhase = "idle" | "opening" | "open" | "exited" | "error" | "closed";

export interface VmTerminalReadReply {
  data_base64: string;
  next_offset: number;
  exited: boolean;
  exit_code?: number;
}

export interface VmTerminalApi {
  open(sessionId: string, cols: number, rows: number): Promise<string>;
  read(sessionId: string, terminalId: string, offset: number): Promise<VmTerminalReadReply>;
  write(sessionId: string, terminalId: string, dataBase64: string): Promise<void>;
  resize(sessionId: string, terminalId: string, cols: number, rows: number): Promise<void>;
  close(sessionId: string, terminalId: string): Promise<void>;
}

export interface VmTerminalConnectionOptions {
  api: VmTerminalApi;
  sessionId: string;
  onData: (bytes: Uint8Array) => void;
  onPhase: (phase: VmTerminalPhase, detail?: string) => void;
  onError?: (message: string) => void;
  /** Mặc định true: tự poll mỗi `pollIntervalMs` khi terminal đang mở. */
  autoPoll?: boolean;
  pollIntervalMs?: number;
}

export const TERMINAL_POLL_INTERVAL_MS = 100;

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function clampDimension(value: number, fallback: number): number {
  if (!Number.isFinite(value)) return fallback;
  return Math.max(1, Math.min(65535, Math.floor(value)));
}

export function encodeBase64Bytes(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let index = 0; index < bytes.length; index += chunk) {
    binary += String.fromCharCode(...bytes.subarray(index, index + chunk));
  }
  return btoa(binary);
}

export function decodeBase64Bytes(data: string): Uint8Array {
  if (data.length === 0) return new Uint8Array(0);
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

/**
 * Kết nối một terminal PTY trong máy ảo: mở terminal qua RPC, poll
 * `terminal_read` từ `next_offset` tuyệt đối, gửi phím qua `terminal_write`,
 * resize và đóng. Mỗi lần gọi RPC đều kiểm thế hệ để bỏ kết quả cũ sau đóng.
 */
export class VmTerminalConnection {
  private readonly options: VmTerminalConnectionOptions;
  private terminalId: string | undefined;
  private offset = 0;
  private cols = 80;
  private rows = 24;
  private generation = 0;
  private stopped = false;
  private polling = false;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private phaseValue: VmTerminalPhase = "idle";
  private visibilityListener: (() => void) | undefined;

  private readonly onVisibilityChange = (): void => {
    if (this.stopped || this.phaseValue !== "open" || !this.terminalId) return;
    if (this.isHidden()) {
      this.clearTimer();
      return;
    }
    if (!(this.options.autoPoll ?? true)) return;
    this.clearTimer();
    void this.pollOnce().then(() => {
      if (!this.stopped && this.phaseValue === "open" && this.terminalId && !this.isHidden()) {
        this.schedulePoll();
      }
    });
  };

  constructor(options: VmTerminalConnectionOptions) {
    this.options = options;
  }

  get phase(): VmTerminalPhase {
    return this.phaseValue;
  }

  get currentOffset(): number {
    return this.offset;
  }

  async open(cols: number, rows: number): Promise<void> {
    if (this.terminalId !== undefined) return;
    const generation = ++this.generation;
    this.stopped = false;
    this.offset = 0;
    this.cols = clampDimension(cols, 80);
    this.rows = clampDimension(rows, 24);
    this.setPhase("opening");
    try {
      const id = await this.options.api.open(this.options.sessionId, this.cols, this.rows);
      if (generation !== this.generation || this.stopped) {
        void this.options.api.close(this.options.sessionId, id).catch(() => {});
        return;
      }
      this.terminalId = id;
      this.setPhase("open");
      if (this.options.autoPoll ?? true) {
        this.attachVisibilityListener();
        this.schedulePoll();
      }
    } catch (error) {
      if (generation !== this.generation || this.stopped) return;
      this.setPhase("error", messageOf(error));
    }
  }

  async pollOnce(): Promise<void> {
    const id = this.terminalId;
    if (!id || this.stopped || this.polling || this.phaseValue !== "open") return;
    const generation = this.generation;
    this.polling = true;
    try {
      const result = await this.options.api.read(this.options.sessionId, id, this.offset);
      if (generation !== this.generation || this.stopped || this.terminalId !== id) return;
      this.offset = Math.max(0, Number(result.next_offset));
      const bytes = decodeBase64Bytes(result.data_base64);
      if (bytes.length > 0) this.options.onData(bytes);
      // Chỉ coi là thoát khi đã đọc rỗng: lần đọc còn dữ liệu thì phải poll
      // tiếp cho tới khi hết phần output còn lại rồi mới chuyển `exited`.
      if (result.exited && bytes.length === 0) {
        this.clearTimer();
        this.detachVisibilityListener();
        this.setPhase(
          "exited",
          result.exit_code === undefined ? undefined : String(result.exit_code),
        );
      }
    } catch (error) {
      if (generation !== this.generation || this.stopped) return;
      this.clearTimer();
      this.detachVisibilityListener();
      this.setPhase("error", messageOf(error));
    } finally {
      this.polling = false;
    }
  }

  async write(data: string | Uint8Array): Promise<void> {
    const id = this.terminalId;
    if (!id || this.stopped) return;
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
    if (bytes.length === 0) return;
    try {
      await this.options.api.write(this.options.sessionId, id, encodeBase64Bytes(bytes));
    } catch (error) {
      if (!this.stopped) this.options.onError?.(messageOf(error));
    }
  }

  async resize(cols: number, rows: number): Promise<void> {
    const nextCols = clampDimension(cols, this.cols);
    const nextRows = clampDimension(rows, this.rows);
    if (nextCols === this.cols && nextRows === this.rows) return;
    this.cols = nextCols;
    this.rows = nextRows;
    const id = this.terminalId;
    if (!id || this.stopped || this.phaseValue !== "open") return;
    try {
      await this.options.api.resize(this.options.sessionId, id, nextCols, nextRows);
    } catch (error) {
      if (!this.stopped) this.options.onError?.(messageOf(error));
    }
  }

  async close(): Promise<void> {
    this.stopped = true;
    this.generation += 1;
    this.clearTimer();
    this.detachVisibilityListener();
    const id = this.terminalId;
    this.terminalId = undefined;
    this.setPhase("closed");
    if (id === undefined) return;
    try {
      await this.options.api.close(this.options.sessionId, id);
    } catch {
      // Đóng terminal đã mất kết nối thì bỏ qua.
    }
  }

  private schedulePoll(): void {
    if (this.stopped || this.phaseValue !== "open" || !this.terminalId) return;
    this.clearTimer();
    const interval = this.options.pollIntervalMs ?? TERMINAL_POLL_INTERVAL_MS;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      if (this.stopped || this.phaseValue !== "open" || !this.terminalId) return;
      if (this.isHidden()) {
        // Không đọc khi tab ẩn; nếu không có listener sự kiện thì tiếp tục
        // hẹn giờ để tự phục vụ ngay khi tab hiện lại.
        if (this.visibilityListener === undefined) this.schedulePoll();
        return;
      }
      void this.pollOnce().then(() => {
        if (this.stopped || this.phaseValue !== "open" || !this.terminalId) return;
        if (!this.isHidden() || this.visibilityListener === undefined) this.schedulePoll();
      });
    }, interval);
  }

  private isHidden(): boolean {
    return typeof document !== "undefined" && document.visibilityState === "hidden";
  }

  private attachVisibilityListener(): void {
    if (
      this.visibilityListener !== undefined ||
      typeof document === "undefined" ||
      typeof document.addEventListener !== "function"
    ) {
      return;
    }
    this.visibilityListener = this.onVisibilityChange;
    document.addEventListener("visibilitychange", this.visibilityListener);
  }

  private detachVisibilityListener(): void {
    if (this.visibilityListener === undefined) return;
    if (typeof document !== "undefined" && typeof document.removeEventListener === "function") {
      document.removeEventListener("visibilitychange", this.visibilityListener);
    }
    this.visibilityListener = undefined;
  }

  private clearTimer(): void {
    if (this.timer !== undefined) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
  }

  private setPhase(phase: VmTerminalPhase, detail?: string): void {
    this.phaseValue = phase;
    this.options.onPhase(phase, detail);
  }
}
