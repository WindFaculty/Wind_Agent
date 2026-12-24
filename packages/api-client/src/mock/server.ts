/**
 * The mock host: checks a request, runs its handler and answers.
 *
 * To add a namespace: write `ns/<name>.ts` exporting a table typed
 * `satisfies Handlers` (keys are method names, parameters and results are
 * inferred), then spread it into `HANDLERS` below. A method without a handler
 * answers `unsupported` and is left out of `system.handshake`. A handler is
 * synchronous; it reports an error with `fail()` and changes state only through
 * `ctx.host.store`, which publishes the events.
 */
import { METHODS, type MethodName, type MethodTypes } from "../generated/methods";
import type { ApiError, ErrorCode } from "../generated/types";
import type {
  Connection,
  ConnectionHandlers,
  HostMessage,
  RequestMessage,
  Transport,
} from "../transport";
import { Clock, seededRandom } from "./clock";
import { EventBus, type Sink } from "./events";
import { apiError, fail, invalid, MockError } from "./fail";
import { approvalHandlers } from "./ns/approval";
import { assistantHandlers } from "./ns/assistant";
import { browserHandlers } from "./ns/browser";
import { changeHandlers } from "./ns/change";
import { companyHandlers } from "./ns/company";
import { codeHandlers } from "./ns/code";
import { eventHandlers } from "./ns/event";
import { extensionHandlers } from "./ns/extension";
import { fileHandlers } from "./ns/file";
import { gitHandlers } from "./ns/git";
import { jobHandlers, Jobs } from "./ns/job";
import { memoryHandlers } from "./ns/memory";
import { modelHandlers } from "./ns/model";
import { notificationHandlers } from "./ns/notification";
import { Orchestration, orchestrationHandlers } from "./ns/orchestration";
import { overviewHandlers } from "./ns/overview";
import { interruptRuns, runHandlers } from "./ns/run";
import { sessionHandlers } from "./ns/session";
import { settingHandlers } from "./ns/setting";
import { systemHandlers } from "./ns/system";
import { turnHandlers } from "./ns/turn";
import { usageHandlers } from "./ns/usage";
import { vmHandlers } from "./ns/vm";
import { voiceHandlers } from "./ns/voice";
import { publishWorkspace, workspaceHandlers } from "./ns/workspace";
import { OverviewFeed } from "./overview";
import { SCRIPTS, seed, type ScenarioName } from "./scenarios";
import { Store } from "./state";
import { TurnEngine } from "./turns";
import { checkParams } from "./validate";

export interface Context {
  host: MockHost;
  /** Identifies the connection the request came on. */
  owner: object;
  sink: Sink;
  /** Runs once the answer is queued. */
  after(run: () => void): void;
}

export type Handlers = {
  [M in MethodName]?: (params: MethodTypes[M]["params"], ctx: Context) => MethodTypes[M]["result"];
};

const HANDLERS: Handlers = {
  ...systemHandlers,
  ...eventHandlers,
  ...jobHandlers,
  ...sessionHandlers,
  ...turnHandlers,
  ...approvalHandlers,
  ...overviewHandlers,
  ...notificationHandlers,
  ...vmHandlers,
  ...assistantHandlers,
  ...browserHandlers,
  ...voiceHandlers,
  ...companyHandlers,
  ...extensionHandlers,
  ...orchestrationHandlers,
  ...runHandlers,
  ...workspaceHandlers,
  ...fileHandlers,
  ...modelHandlers,
  ...memoryHandlers,
  ...usageHandlers,
  ...settingHandlers,
  ...changeHandlers,
  ...codeHandlers,
  ...gitHandlers,
};

export interface MockOptions {
  scenario?: ScenarioName;
  /** How fast virtual time runs compared with real time. */
  speed?: number;
  seed?: number;
  /** Events kept per topic for replay. */
  eventBuffer?: number;
}

export interface MockControl {
  /** Ends every open connection. Opening again works. */
  disconnect(): void;
  /** Makes the next call of `method` fail without doing anything. */
  failNext(method: MethodName, error: ErrorCode | ApiError): void;
  /** Delays everything the host sends. */
  setLatency(ms: number): void;
  /** Stops following real time and runs the next `ms` at once. */
  advance(ms: number): void;
  /** Restarts the host: new event epoch, running turns become `interrupted`. */
  restart(): void;
}

type Outcome = { result: unknown } | { error: ApiError };

interface Command {
  /** Method and parameters, to tell a repeat from a reused id. */
  call: string;
  outcome: Outcome;
}

/** Finished commands whose result is kept for a client that sends them again. */
const MAX_REMEMBERED = 1024;

/** JSON with sorted keys: the order of fields does not make two calls differ. */
const canonical = (value: unknown): string =>
  JSON.stringify(value, (_, entry: unknown) =>
    entry && typeof entry === "object" && !Array.isArray(entry)
      ? Object.fromEntries(Object.entries(entry).sort(([a], [b]) => (a < b ? -1 : 1)))
      : entry,
  );

function failure(error: unknown): { error: ApiError } {
  if (error instanceof MockError) return { error: error.data };
  return { error: apiError("internal", `Lỗi trong bản giả lập: ${String(error)}`) };
}

function attempt(run: () => Outcome): Outcome {
  try {
    return run();
  } catch (error) {
    return failure(error);
  }
}

export class MockHost {
  readonly methods = Object.keys(HANDLERS)
    .filter((name) => name in METHODS)
    .sort();
  readonly clock: Clock;
  readonly bus: EventBus;
  readonly store: Store;
  readonly turns: TurnEngine;
  readonly jobs: Jobs;
  readonly overview: OverviewFeed;
  readonly orchestration: Orchestration;
  private readonly links = new Set<Link>();
  private readonly commands = new Map<string, Command>();
  private readonly failures = new Map<string, ApiError[]>();
  private readonly random: () => number;
  private latency = 0;
  private dropped = false;

  constructor(options: MockOptions = {}) {
    const { scenario = "chat", speed = 1, seed: seedValue = 1, eventBuffer = 2000 } = options;
    if (!(speed > 0)) throw new RangeError("speed must be positive");
    this.random = seededRandom(seedValue);
    this.clock = new Clock(speed);
    this.bus = new EventBus(this.epoch(), eventBuffer);
    this.store = new Store(this.clock, this.bus);
    this.jobs = new Jobs(this.clock, this.store);
    this.orchestration = new Orchestration(this.clock, this.bus, this.store);
    seed(this.store, scenario);
    // After seeding: only real changes republish a workspace.
    this.store.onWorkspaceTouched = (workspaceId) => publishWorkspace(this, workspaceId);
    this.overview = new OverviewFeed(this.clock, this.bus, this.store);
    // After seeding: the sample data is the starting point, not a change.
    this.bus.onChange = () => this.overview.touch();
    this.orchestration.start();
    this.turns = new TurnEngine(
      this.clock,
      this.bus,
      this.store,
      this.random,
      {
        disconnectOnce: () => {
          if (this.dropped) return;
          this.dropped = true;
          this.disconnect();
        },
      },
      SCRIPTS[scenario],
    );
  }

  readonly transport: Transport = {
    open: (handlers) => {
      if (this.store.shuttingDown) return Promise.reject(new Error("Host đã tắt."));
      const link = new Link(this, handlers);
      this.links.add(link);
      return Promise.resolve<Connection>(link);
    },
  };

  readonly control: MockControl = {
    disconnect: () => this.disconnect(),
    failNext: (method, error) => {
      const data = typeof error === "string" ? apiError(error, "Lỗi giả lập.") : error;
      this.failures.set(method, [...(this.failures.get(method) ?? []), data]);
    },
    setLatency: (ms) => {
      this.latency = ms;
    },
    advance: (ms) => this.clock.advance(ms),
    restart: () => {
      this.disconnect("Host khởi động lại.");
      this.turns.interruptAll();
      this.jobs.interruptAll();
      this.commands.clear();
      this.bus.reset(this.epoch());
      this.orchestration.interruptAll();
      interruptRuns(this.store);
    },
  };

  disconnect(reason = "Mất kết nối với host."): void {
    for (const link of Array.from(this.links)) link.drop(reason);
  }

  remove(link: Link): void {
    this.links.delete(link);
    this.bus.drop(link);
  }

  send(link: Link, message: HostMessage): void {
    link.queue(message, this.clock, this.latency);
  }

  receive(link: Link, request: RequestMessage): void {
    const after: (() => void)[] = [];
    const outcome = this.handle(link, request, after);
    if ("error" in outcome) {
      const { code, message } = outcome.error;
      const rpc = code === "invalid_params" ? -32602 : code === "unsupported" ? -32601 : -32000;
      this.send(link, {
        jsonrpc: "2.0",
        id: request.id,
        error: { code: rpc, message, data: outcome.error },
      });
    } else {
      this.send(link, { jsonrpc: "2.0", id: request.id, result: outcome.result });
    }
    for (const run of after) run();
  }

  private handle(link: Link, request: RequestMessage, after: (() => void)[]): Outcome {
    const method = request.method as MethodName;
    const injected = this.failures.get(method)?.shift();
    if (injected) return { error: injected };
    try {
      if (!link.greeted && method !== "system.handshake") {
        fail("invalid_state", "Phải gọi system.handshake trước.");
      }
      const spec = Object.hasOwn(METHODS, method) ? METHODS[method] : undefined;
      const handler = spec && HANDLERS[method];
      if (!spec || !handler) fail("unsupported", `Host chưa hỗ trợ ${request.method}.`);
      const params = request.params ?? {};
      const problem = checkParams(method, params);
      if (problem) invalid(problem.field, problem.message);
      const context: Context = {
        host: this,
        owner: link,
        sink: (frame) => this.send(link, { jsonrpc: "2.0", method: "event", params: frame }),
        after: (run) => after.push(run),
      };
      const run = (): Outcome => {
        const call = handler as (params: unknown, ctx: Context) => unknown;
        const outcome = attempt(() => ({
          result: JSON.parse(JSON.stringify(call(params, context))) as unknown,
        }));
        if (method === "system.handshake" && "result" in outcome) link.greeted = true;
        return outcome;
      };
      // A subscription belongs to its connection, so it is never answered from memory.
      if (spec.kind === "query" || method.startsWith("event.")) return run();
      const id = request.request_id;
      if (!id) invalid("request_id", "Lệnh phải có request_id.");
      const call = canonical([method, params]);
      const known = this.commands.get(id);
      if (known) {
        if (known.call !== call) invalid("request_id", "request_id này đã dùng cho một lệnh khác.");
        return known.outcome;
      }
      const outcome = run();
      this.commands.set(id, { call, outcome });
      if (this.commands.size > MAX_REMEMBERED) {
        this.commands.delete(this.commands.keys().next().value as string);
      }
      return outcome;
    } catch (error) {
      return failure(error);
    }
  }

  private epoch(): string {
    return Math.floor(this.random() * 36 ** 6)
      .toString(36)
      .padStart(6, "0");
  }
}

class Link implements Connection {
  /** Set once `system.handshake` succeeded; nothing else is served before. */
  greeted = false;
  private open = true;
  private lastDue = 0;

  constructor(
    private readonly host: MockHost,
    private readonly handlers: ConnectionHandlers,
  ) {}

  send(message: RequestMessage): void {
    if (!this.open) return;
    const copy = JSON.parse(JSON.stringify(message)) as RequestMessage;
    this.host.clock.schedule(0, () => {
      if (this.open) this.host.receive(this, copy);
    });
  }

  close(): void {
    this.open = false;
    this.host.remove(this);
  }

  drop(reason: string): void {
    if (!this.open) return;
    this.close();
    this.handlers.onClose(reason);
  }

  queue(message: HostMessage, clock: Clock, latency: number): void {
    const now = clock.now();
    // Never earlier than the message before it, so that order is kept.
    this.lastDue = Math.max(this.lastDue, now + latency);
    // The receiver gets its own copy: it may change what it is given.
    const wire = JSON.stringify(message);
    clock.schedule(this.lastDue - now, () => {
      if (this.open) this.handlers.onMessage(JSON.parse(wire) as HostMessage);
    });
  }
}
