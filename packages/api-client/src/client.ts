import {
  ApiError,
  ConnectionLost,
  cancelled,
  isApiError,
  timedOut,
  unavailable,
} from "./errors";
import { EventHub, type EventApi, type Link, type TopicEvent } from "./events";
import { API_VERSION, METHODS, type Api, type MethodName } from "./generated/methods";
import type { ClientInfo, HandshakeResult, Job, JobAccepted } from "./generated/types";
import { waitForJob, type WaitOptions } from "./job";
import type { Connection, HostMessage, ResponseMessage, Transport } from "./transport";

export interface CallOptions {
  signal?: AbortSignal;
  /** Overrides the time limit of the method. */
  timeoutMs?: number;
}

export type ClientStatus = "idle" | "connecting" | "connected" | "reconnecting" | "closed";

export interface ClientOptions {
  /** Delay before reconnecting; it doubles up to `maxMs`, with jitter. */
  reconnect?: { initialMs?: number; maxMs?: number };
  /** Receives what an event handler or a listener threw. */
  onHandlerError?(error: unknown): void;
}

export type Client = Omit<Api, "job"> & {
  job: Api["job"] & {
    /** Resolves with `Job.result`, throws `ApiError` when the job fails or is cancelled. */
    wait(jobId: string, options?: WaitOptions): Promise<Job["result"]>;
  };
  event: EventApi;
  connect(params: { client: ClientInfo }): Promise<HandshakeResult>;
  close(): void;
  readonly status: ClientStatus;
  onStatus(listener: (status: ClientStatus) => void): () => void;
  /** Whether the connected host serves a method. */
  supports(method: MethodName): boolean;
};

interface Waiter {
  resolve(result: unknown): void;
  reject(error: unknown): void;
  release(): void;
}

/** One call, possibly shared by several callers and sent over several connections. */
interface Pending {
  readonly method: MethodName;
  readonly params: () => unknown;
  readonly requestId: string | undefined;
  /** Whether the call survives a lost connection. */
  readonly resend: boolean;
  /** Set while other callers may join. */
  readonly key: string | undefined;
  readonly onResult: ((result: unknown) => void) | undefined;
  readonly waiters: Set<Waiter>;
  wireId: number | undefined;
}

interface RequestSpec {
  method: MethodName;
  params: () => unknown;
  options?: CallOptions;
  resend?: boolean;
  onResult?: (result: unknown) => void;
  /** Sent before the handshake is done. */
  handshake?: boolean;
}

/** JSON with sorted keys, so that equal parameters give equal text. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, entry: unknown) =>
    entry !== null && typeof entry === "object" && !Array.isArray(entry)
      ? Object.fromEntries(Object.entries(entry).sort(([a], [b]) => (a < b ? -1 : 1)))
      : entry,
  );
}

class Session {
  status: ClientStatus = "idle";
  host: HandshakeResult | undefined;
  readonly hub: EventHub;

  private connection: Connection | undefined;
  /** Grows with every connection, so that messages of an old one are ignored. */
  private generation = 0;
  private ready = false;
  private clientInfo: ClientInfo | undefined;
  private connecting: Promise<HandshakeResult> | undefined;
  private reconnectTimer: ReturnType<typeof setTimeout> | undefined;
  private reconnects = 0;
  private lastId = 0;
  private readonly requests = new Set<Pending>();
  private readonly inflight = new Map<number, Pending>();
  private readonly shared = new Map<string, Pending>();
  private readonly statusListeners = new Set<(status: ClientStatus) => void>();
  private readonly sleepers = new Set<() => void>();

  constructor(
    private readonly transport: Transport,
    private readonly options: ClientOptions,
  ) {
    const link: Link = {
      request: async (method, params, onResult) => {
        await this.request({
          method,
          params,
          resend: false,
          ...(onResult && {
            // The host answers `event.*` with the result type of that method.
            onResult: (result) => onResult(result as Parameters<typeof onResult>[0]),
          }),
        });
      },
      assertOpen: () => this.assertOpen(),
      isConnected: () => this.ready,
      backoff: (attempt) => this.backoff(attempt),
      guard: (run) => this.guard(run),
    };
    this.hub = new EventHub(link);
  }

  connect(client: ClientInfo): Promise<HandshakeResult> {
    if (this.status === "closed") return Promise.reject(cancelled("Client đã đóng."));
    if (this.connecting) return this.connecting;
    if (this.host && this.status !== "idle") return Promise.resolve(this.host);
    this.clientInfo = client;
    this.setStatus("connecting");
    this.connecting = this.open()
      .catch((error: unknown) => {
        const failure = isApiError(error)
          ? error
          : unavailable("Không mở được kết nối tới host.");
        if (failure.code === "version_mismatch") this.close();
        else if (this.status !== "closed") {
          this.failAll(failure);
          this.setStatus("idle");
        }
        throw failure;
      })
      .finally(() => {
        this.connecting = undefined;
      });
    return this.connecting;
  }

  close(): void {
    if (this.status === "closed") return;
    this.ready = false;
    this.generation += 1;
    clearTimeout(this.reconnectTimer);
    this.setStatus("closed");
    this.failAll(cancelled("Client đã đóng."));
    this.hub.close();
    for (const wake of this.sleepers) wake();
    this.connection?.close();
    this.connection = undefined;
    this.statusListeners.clear();
  }

  onStatus(listener: (status: ClientStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => void this.statusListeners.delete(listener);
  }

  request(spec: RequestSpec): Promise<unknown> {
    const { method, options = {}, resend = true } = spec;
    const { signal } = options;
    if (signal?.aborted) return Promise.reject(cancelled());
    try {
      this.assertOpen();
    } catch (error) {
      return Promise.reject(error);
    }

    const { kind, timeout_ms } = METHODS[method];
    const key = kind === "query" && resend ? `${method} ${canonical(spec.params())}` : undefined;
    const joined = key === undefined ? undefined : this.shared.get(key);
    const pending: Pending = joined ?? {
      method,
      params: spec.params,
      requestId: kind === "query" ? undefined : crypto.randomUUID(),
      resend,
      key,
      onResult: spec.onResult,
      waiters: new Set(),
      wireId: undefined,
    };

    const answer = new Promise<unknown>((resolve, reject) => {
      const leave = (error: ApiError): void => {
        waiter.release();
        pending.waiters.delete(waiter);
        if (pending.waiters.size === 0) this.forget(pending);
        reject(error);
      };
      const onAbort = (): void => leave(cancelled());
      const timer = setTimeout(() => leave(timedOut()), options.timeoutMs ?? timeout_ms);
      const waiter: Waiter = {
        resolve,
        reject,
        release: () => {
          clearTimeout(timer);
          signal?.removeEventListener("abort", onAbort);
        },
      };
      signal?.addEventListener("abort", onAbort);
      pending.waiters.add(waiter);
    });

    if (!joined) {
      this.requests.add(pending);
      if (key !== undefined) this.shared.set(key, pending);
      if (this.ready || spec.handshake) this.transmit(pending);
    }
    return answer;
  }

  backoff(attempt: number): Promise<void> {
    if (this.status === "closed") return Promise.resolve();
    return new Promise((resolve) => {
      const wake = (): void => {
        clearTimeout(timer);
        this.sleepers.delete(wake);
        resolve();
      };
      const timer = setTimeout(wake, this.delay(attempt));
      this.sleepers.add(wake);
    });
  }

  private assertOpen(): void {
    if (this.status === "closed") throw cancelled("Client đã đóng.");
    if (this.status === "idle") throw unavailable("Chưa kết nối: hãy gọi connect() trước.");
  }

  private async open(): Promise<HandshakeResult> {
    const client = this.clientInfo;
    if (!client) throw unavailable("Chưa kết nối: hãy gọi connect() trước.");
    const generation = (this.generation += 1);
    const current = (): boolean => generation === this.generation;
    const connection = await this.transport.open({
      onMessage: (message) => {
        if (current()) this.receive(message);
      },
      onClose: () => {
        if (current()) this.lost();
      },
    });
    if (!current()) {
      connection.close();
      throw new ConnectionLost();
    }
    this.connection = connection;
    try {
      // The result type is fixed by the contract of `system.handshake`.
      const host = (await this.request({
        method: "system.handshake",
        params: () => ({ api_version: API_VERSION, client }),
        resend: false,
        handshake: true,
      })) as HandshakeResult;
      if (!current()) throw new ConnectionLost();
      if (host.api_version !== API_VERSION) {
        throw new ApiError({
          code: "version_mismatch",
          message: `Host dùng API v${host.api_version}, giao diện cần v${API_VERSION}.`,
          retryable: false,
        });
      }
      this.host = host;
      this.ready = true;
      this.reconnects = 0;
      // Before sending, so that a send that fails here schedules a reconnect.
      this.setStatus("connected");
      this.hub.reconnected();
      for (const pending of this.requests) {
        if (pending.wireId === undefined) this.transmit(pending);
      }
      return host;
    } catch (error) {
      if (current()) {
        this.generation += 1;
        this.connection = undefined;
        connection.close();
      }
      throw error;
    }
  }

  private transmit(pending: Pending): void {
    const connection = this.connection;
    if (!connection) return;
    const id = (this.lastId += 1);
    pending.wireId = id;
    this.inflight.set(id, pending);
    try {
      connection.send({
        jsonrpc: "2.0",
        id,
        method: pending.method,
        params: pending.params(),
        ...(pending.requestId !== undefined && { request_id: pending.requestId }),
      });
    } catch {
      connection.close();
      this.lost();
    }
  }

  private receive(message: HostMessage): void {
    if ("method" in message) this.hub.dispatch(message.params);
    else this.answer(message);
  }

  private answer({ id, result, error }: ResponseMessage): void {
    const pending = this.inflight.get(id);
    if (!pending) return;
    this.forget(pending);
    if (!error) this.guard(() => pending.onResult?.(result));
    for (const waiter of pending.waiters) {
      waiter.release();
      if (error) waiter.reject(new ApiError(error.data));
      else waiter.resolve(result);
    }
  }

  private forget(pending: Pending): void {
    this.requests.delete(pending);
    if (pending.wireId !== undefined) this.inflight.delete(pending.wireId);
    if (pending.key !== undefined && this.shared.get(pending.key) === pending) {
      this.shared.delete(pending.key);
    }
  }

  private fail(pending: Pending, error: ApiError): void {
    this.forget(pending);
    for (const waiter of pending.waiters) {
      waiter.release();
      waiter.reject(error);
    }
    pending.waiters.clear();
  }

  private failAll(error: ApiError): void {
    for (const pending of this.requests) this.fail(pending, error);
  }

  private lost(): void {
    const wasConnected = this.status === "connected";
    this.ready = false;
    this.generation += 1;
    this.connection = undefined;
    // Before failing calls, so that the hub sees its topics as not live when they retry.
    this.hub.disconnected();
    if (wasConnected) this.setStatus("reconnecting");
    for (const pending of this.requests) {
      if (pending.wireId !== undefined) {
        this.inflight.delete(pending.wireId);
        pending.wireId = undefined;
      }
      if (!pending.resend) this.fail(pending, new ConnectionLost());
    }
    if (wasConnected) this.scheduleReconnect();
  }

  private scheduleReconnect(): void {
    if (this.status !== "reconnecting") return;
    this.reconnectTimer = setTimeout(() => {
      this.open().catch((error: unknown) => {
        if (isApiError(error, "version_mismatch")) this.close();
        else this.scheduleReconnect();
      });
    }, this.delay(this.reconnects++));
  }

  private delay(attempt: number): number {
    const { initialMs = 250, maxMs = 10_000 } = this.options.reconnect ?? {};
    return Math.min(maxMs, initialMs * 2 ** attempt) * (0.5 + Math.random() / 2);
  }

  private setStatus(status: ClientStatus): void {
    if (this.status === status) return;
    this.status = status;
    for (const listener of Array.from(this.statusListeners)) this.guard(() => listener(status));
  }

  guard(run: () => void): void {
    try {
      run();
    } catch (error) {
      (this.options.onHandlerError ?? console.error)(error);
    }
  }
}

type Namespace = { [name: string]: Namespace | ((...args: never[]) => unknown) };

type JobWaiter = (jobId: string, options?: WaitOptions) => Promise<unknown>;

/** Builds `api.a.b()` for every method `a.b`. */
function methodTree(session: Session, wait: JobWaiter): Api {
  const root: Namespace = {};
  // `Object.keys` widens to string; `METHODS` is keyed by `MethodName`.
  for (const method of Object.keys(METHODS) as MethodName[]) {
    // `connect()` and `api.event` wrap these.
    if (method === "system.handshake" || method.startsWith("event.")) continue;
    const path = method.split(".");
    const leaf = path.pop() ?? method;
    let node = root;
    for (const part of path) {
      const next = (node[part] ??= {});
      if (typeof next === "function") throw new Error(`${method} trùng tên với một method`);
      node = next;
    }
    const request = (params: unknown = {}, options?: CallOptions) =>
      session.request({ method, params: () => params, ...(options && { options }) });
    if (METHODS[method].kind === "job") {
      node[leaf] = async (params: unknown = {}, options?: CallOptions) => {
        const accepted = (await request(params, options)) as JobAccepted;
        return {
          job_id: accepted.job_id,
          wait: (waitOptions?: WaitOptions) => wait(accepted.job_id, waitOptions),
        };
      };
    } else {
      node[leaf] = request;
    }
  }
  // `Api` and `METHODS` are generated from one source, so the tree has the shape of `Api`.
  return root as unknown as Api;
}

export function createClient(transport: Transport, options: ClientOptions = {}): Client {
  const session = new Session(transport, options);
  const wait: JobWaiter = (jobId, waitOptions) =>
    waitForJob(
      session.hub,
      (id, signal) =>
        session.request({
          method: "job.get",
          params: () => ({ job_id: id }),
          options: { signal },
        }) as Promise<Job>,
      (attempt) => session.backoff(attempt),
      jobId,
      waitOptions,
    );
  const api = methodTree(session, wait);

  const event: EventApi = {
    subscribe: (topics, handler, subscribeOptions) =>
      session.hub.watch(topics, {
        // The host sends on a topic only the events of its family.
        event: (frame) => handler(frame as TopicEvent<(typeof topics)[number]["topic"]>),
        resync: (topic) => subscribeOptions.onResync(topic),
        error: (topic, error) => subscribeOptions.onError?.(topic, error),
      }),
  };

  return {
    ...api,
    job: {
      ...api.job,
      wait: (jobId, waitOptions) => wait(jobId, waitOptions) as Promise<Job["result"]>,
    },
    event,
    connect: ({ client }) => session.connect(client),
    close: () => session.close(),
    get status() {
      return session.status;
    },
    onStatus: (listener) => session.onStatus(listener),
    supports: (method) => session.host?.methods.includes(method) ?? false,
  };
}
