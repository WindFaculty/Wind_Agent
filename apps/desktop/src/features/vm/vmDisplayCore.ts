// Kết nối noVNC cho màn hình máy ảo (G6 D2): tách khỏi React để thử được
// với noVNC giả lập; noVNC được nạp động để không tăng bundle khởi động.

export type VmDisplayPhase = "idle" | "starting" | "connected" | "disconnected" | "error";

export interface VmDisplayRfb {
  scaleViewport: boolean;
  viewOnly: boolean;
  disconnect(): void;
  addEventListener(type: string, listener: (event: unknown) => void): void;
  removeEventListener?(type: string, listener: (event: unknown) => void): void;
}

export type VmDisplayRfbConstructor = new (target: HTMLElement, url: string) => VmDisplayRfb;

export type VmDisplayRfbModule = { default: VmDisplayRfbConstructor };

export type VmDisplayRfbLoader = () => Promise<VmDisplayRfbModule>;

export const DISPLAY_RETRY_DELAY_MS = 2_000;

const loadNoVnc: VmDisplayRfbLoader = () => import("@novnc/novnc");

export interface VmDisplayConnectionOptions {
  target: HTMLElement;
  url: string;
  /** Xin URL mới (vé một lần) trước mỗi lần kết nối/nối lại; thay cho `url` khi có. */
  refreshUrl?: () => Promise<string>;
  viewOnly: boolean;
  onPhase: (phase: VmDisplayPhase, detail?: string) => void;
  loadRfb?: VmDisplayRfbLoader;
  retryDelayMs?: number;
  schedule?: (callback: () => void, delayMs: number) => () => void;
}

/**
 * Một phiên xem màn hình: tạo RFB (scaleViewport bật), theo dõi connect /
 * disconnect, tự nối lại sau khi mất kết nối, và cập nhật viewOnly trực tiếp.
 */
export class VmDisplayConnection {
  private readonly options: VmDisplayConnectionOptions;
  private rfb: VmDisplayRfb | undefined;
  private stopped = false;
  private attempt = 0;
  private cancelRetry: (() => void) | undefined;

  constructor(options: VmDisplayConnectionOptions) {
    this.options = options;
  }

  async start(): Promise<void> {
    this.stopped = false;
    await this.connect();
  }

  setViewOnly(viewOnly: boolean): void {
    this.options.viewOnly = viewOnly;
    if (this.rfb) this.rfb.viewOnly = viewOnly;
  }

  stop(): void {
    this.stopped = true;
    this.clearRetry();
    const rfb = this.rfb;
    this.rfb = undefined;
    if (rfb) {
      try {
        rfb.disconnect();
      } catch {
        // noVNC đã đóng sẵn thì bỏ qua.
      }
    }
  }

  private clearRetry(): void {
    this.cancelRetry?.();
    this.cancelRetry = undefined;
  }

  private async connect(): Promise<void> {
    if (this.stopped) return;
    this.options.onPhase(this.attempt === 0 ? "starting" : "disconnected");
    let Rfb: VmDisplayRfbConstructor;
    try {
      const loader = this.options.loadRfb ?? loadNoVnc;
      const module = await loader();
      Rfb = module.default;
    } catch (error) {
      if (this.stopped) return;
      this.options.onPhase("error", error instanceof Error ? error.message : String(error));
      return;
    }
    if (this.stopped) return;
    let url = this.options.url;
    if (this.options.refreshUrl) {
      try {
        url = await this.options.refreshUrl();
      } catch (error) {
        if (this.stopped) return;
        this.options.onPhase("error", error instanceof Error ? error.message : String(error));
        return;
      }
      if (this.stopped) return;
    }
    let rfb: VmDisplayRfb;
    try {
      rfb = new Rfb(this.options.target, url);
    } catch (error) {
      this.options.onPhase("error", error instanceof Error ? error.message : String(error));
      return;
    }
    this.rfb = rfb;
    rfb.scaleViewport = true;
    rfb.viewOnly = this.options.viewOnly;
    rfb.addEventListener("connect", () => {
      if (this.rfb !== rfb || this.stopped) return;
      this.attempt = 0;
      this.options.onPhase("connected");
    });
    rfb.addEventListener("disconnect", () => {
      if (this.rfb !== rfb || this.stopped) return;
      this.rfb = undefined;
      this.options.onPhase("disconnected");
      this.scheduleRetry();
    });
    rfb.addEventListener("securityfailure", () => {
      if (this.rfb !== rfb || this.stopped) return;
      this.options.onPhase("error", "securityfailure");
    });
  }

  private scheduleRetry(): void {
    if (this.stopped) return;
    const delay = this.options.retryDelayMs ?? DISPLAY_RETRY_DELAY_MS;
    const schedule =
      this.options.schedule ??
      ((callback: () => void, ms: number) => {
        const timer = setTimeout(callback, ms);
        return () => clearTimeout(timer);
      });
    this.cancelRetry = schedule(() => {
      this.cancelRetry = undefined;
      if (this.stopped) return;
      this.attempt += 1;
      void this.connect();
    }, delay);
  }
}
