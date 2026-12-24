/**
 * View-only live screen controller backed by a dynamically loaded noVNC client.
 * Kept outside React so the open, reconnect, late-close and view-only rules can
 * be verified directly against a fake RFB and virtual clock.
 */

export type LivePhase = "connecting" | "preparing" | "connected" | "reconnecting" | "error" | "closed";

export interface LiveState {
  phase: LivePhase;
  error?: string;
}

export interface RfbClient {
  background: string;
  clipViewport: boolean;
  focusOnClick: boolean;
  resizeSession: boolean;
  scaleViewport: boolean;
  viewOnly: boolean;
  disconnect(): void;
  addEventListener(type: string, listener: (event: unknown) => void): void;
  removeEventListener(type: string, listener: (event: unknown) => void): void;
}

export type RfbConstructor = new (target: HTMLElement, url: string) => RfbClient;
export type RfbLoader = () => Promise<{ default: RfbConstructor }>;
export type Schedule = (run: () => void, delayMs: number) => () => void;

export interface DisplayApi {
  open(): Promise<{ stream: { url: string } }>;
  ticket(): Promise<{ url: string }>;
  close(): Promise<unknown>;
}

export interface LiveDisplayOptions {
  target: HTMLElement;
  api: DisplayApi;
  onState(state: LiveState): void;
  /** Whether `open` failed only because the machine still gets its screen ready; it is then tried again. */
  isPreparing?(error: unknown): boolean;
  loadRfb?: RfbLoader;
  /** First reconnect delay; doubles on consecutive drops up to `maxRetryDelayMs`. */
  retryDelayMs?: number;
  maxRetryDelayMs?: number;
  schedule?: Schedule;
}

export const INITIAL_RETRY_MS = 1_000;
export const MAX_RETRY_MS = 10_000;
export const PREPARING_RETRY_MS = 3_000;

const loadNoVnc: RfbLoader = () => import("@novnc/novnc");

const defaultSchedule: Schedule = (run, delayMs) => {
  const timer = setTimeout(run, delayMs);
  return () => clearTimeout(timer);
};

function errorMessage(error: unknown): string {
  if (error instanceof Error && error.message) return error.message;
  const text = String(error);
  return text || "Không rõ nguyên nhân.";
}

function securityFailureReason(event: unknown): string {
  if (typeof event === "object" && event !== null && "detail" in event) {
    const detail = (event as { detail?: { reason?: unknown } }).detail;
    if (typeof detail?.reason === "string" && detail.reason.trim()) return detail.reason;
  }
  return "Xác thực kết nối màn hình thất bại.";
}

/** Tracks the active viewer per screen so a late close from an old mount never closes a newer one. */
export class DisplayClaims {
  private readonly owners = new Map<string, symbol>();

  claim(key: string): symbol {
    const token = Symbol(key);
    this.owners.set(key, token);
    return token;
  }

  release(key: string, token: symbol): void {
    if (this.owners.get(key) === token) this.owners.delete(key);
  }

  superseded(key: string, token: symbol): boolean {
    const current = this.owners.get(key);
    return current !== undefined && current !== token;
  }
}

export class LiveDisplay {
  private readonly target: HTMLElement;
  private readonly api: DisplayApi;
  private readonly onState: (state: LiveState) => void;
  private readonly isPreparing: (error: unknown) => boolean;
  private readonly loadRfb: RfbLoader;
  private readonly retryDelayMs: number;
  private readonly maxRetryDelayMs: number;
  private readonly schedule: Schedule;

  private rfbClass: RfbConstructor | undefined;
  private rfb: RfbClient | undefined;
  private detachListeners: (() => void) | undefined;
  private cancelRetry: (() => void) | undefined;
  private started = false;
  private stopped = false;
  private opened = false;
  private closeSent = false;
  private attempt = 0;

  constructor(options: LiveDisplayOptions) {
    this.target = options.target;
    this.api = options.api;
    this.onState = options.onState;
    this.isPreparing = options.isPreparing ?? (() => false);
    this.loadRfb = options.loadRfb ?? loadNoVnc;
    this.retryDelayMs = options.retryDelayMs ?? INITIAL_RETRY_MS;
    this.maxRetryDelayMs = options.maxRetryDelayMs ?? MAX_RETRY_MS;
    this.schedule = options.schedule ?? defaultSchedule;
  }

  async start(): Promise<void> {
    if (this.stopped || this.started) return;
    this.started = true;
    this.emit("connecting");
    await this.open();
  }

  private async open(): Promise<void> {
    let url: string;
    try {
      const opened = await this.api.open();
      this.opened = true;
      if (this.stopped) {
        // Closed while `open` was still in flight: compensate so the host drops the relay.
        this.closeHost();
        return;
      }
      url = opened.stream.url;
    } catch (error) {
      if (this.stopped) return;
      if (this.isPreparing(error)) {
        this.emit("preparing");
        this.cancelRetry = this.schedule(() => {
          this.cancelRetry = undefined;
          void this.open();
        }, PREPARING_RETRY_MS);
        return;
      }
      this.emit("error", errorMessage(error));
      return;
    }
    await this.attach(url);
  }

  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.cancelRetry?.();
    this.cancelRetry = undefined;
    this.detachRfb(true);
    if (this.opened) this.closeHost();
    this.emit("closed");
  }

  private async attach(url: string): Promise<void> {
    if (this.stopped) return;
    if (!this.rfbClass) {
      try {
        this.rfbClass = (await this.loadRfb()).default;
      } catch (error) {
        if (this.stopped) return;
        this.closeHost();
        this.emit("error", errorMessage(error));
        return;
      }
      if (this.stopped) return;
    }

    let rfb: RfbClient;
    try {
      rfb = new this.rfbClass(this.target, url);
    } catch (error) {
      this.closeHost();
      this.emit("error", errorMessage(error));
      return;
    }

    // Lock the viewer to read-only before subscribing to connection events.
    rfb.viewOnly = true;
    rfb.focusOnClick = false;
    rfb.scaleViewport = true;
    rfb.resizeSession = false;
    rfb.clipViewport = false;
    rfb.background = "transparent";

    const onConnect = () => {
      if (this.rfb !== rfb || this.stopped) return;
      this.attempt = 0;
      this.emit("connected");
    };
    const onDisconnect = () => {
      if (this.rfb !== rfb || this.stopped) return;
      this.detachRfb(false);
      this.emit("reconnecting");
      this.scheduleReconnect();
    };
    const refuse = (reason: string) => {
      if (this.rfb !== rfb || this.stopped) return;
      this.detachRfb(true);
      this.closeHost();
      this.emit("error", reason);
    };
    const onSecurityFailure = (event: unknown) => refuse(securityFailureReason(event));
    // The ticket in the URL is the only key; without this noVNC would wait for a password for ever.
    const onCredentials = () => refuse("Màn hình của máy ảo đòi mật khẩu.");

    this.rfb = rfb;
    this.detachListeners = () => {
      rfb.removeEventListener("connect", onConnect);
      rfb.removeEventListener("disconnect", onDisconnect);
      rfb.removeEventListener("securityfailure", onSecurityFailure);
      rfb.removeEventListener("credentialsrequired", onCredentials);
    };
    rfb.addEventListener("connect", onConnect);
    rfb.addEventListener("disconnect", onDisconnect);
    rfb.addEventListener("securityfailure", onSecurityFailure);
    rfb.addEventListener("credentialsrequired", onCredentials);
  }

  private scheduleReconnect(): void {
    if (this.stopped) return;
    const delay = Math.min(this.maxRetryDelayMs, this.retryDelayMs * 2 ** this.attempt);
    this.attempt += 1;
    this.cancelRetry = this.schedule(() => {
      this.cancelRetry = undefined;
      void this.reconnect();
    }, delay);
  }

  private async reconnect(): Promise<void> {
    if (this.stopped) return;
    let url: string;
    try {
      const ticket = await this.api.ticket();
      if (this.stopped) return;
      url = ticket.url;
    } catch {
      // The host closed the screen, as when a paused worker goes on: open it anew.
      if (!this.stopped) await this.open();
      return;
    }
    await this.attach(url);
  }

  private detachRfb(disconnect: boolean): void {
    const rfb = this.rfb;
    const detach = this.detachListeners;
    this.rfb = undefined;
    this.detachListeners = undefined;
    detach?.();
    if (disconnect && rfb) {
      try {
        rfb.disconnect();
      } catch {
        // Ignore if noVNC already tore down the socket.
      }
    }
  }

  private closeHost(): void {
    if (this.closeSent) return;
    this.closeSent = true;
    void this.api.close().catch(() => undefined);
  }

  private emit(phase: LivePhase, error?: string): void {
    this.onState({
      phase,
      ...(error !== undefined && { error }),
    });
  }
}
