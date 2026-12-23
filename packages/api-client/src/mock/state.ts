import type {
  Approval,
  ApprovalState,
  Item,
  ItemBody,
  Job,
  ModelRef,
  Notification,
  ServiceName,
  ServiceState,
  ServiceStatus,
  Session,
  Spec,
  SystemStatusResult,
  Todo,
  Turn,
  UsageCall,
} from "../generated/types";
import type { Clock } from "./clock";
import type { EventBus } from "./events";
import { fail } from "./fail";
import type { PlanRecord } from "./ns/orchestration";

export const MOCK_WORKSPACE_ID = "ws_mock";
export const DEFAULT_MODEL: ModelRef = { provider_id: "openrouter", model_id: "claude-sonnet" };
export const FALLBACK_MODEL: ModelRef = { provider_id: "nvidia", model_id: "deepseek-v4" };
export const HOST_VERSION = "2.0.0-mock";

export interface SessionRecord {
  session: Session;
  /** Oldest first. */
  items: Item[];
  turns: Turn[];
  todos: Todo[];
}

export interface Provider {
  provider_id: string;
  enabled: boolean;
  healthy: boolean;
}

export interface Blob {
  bytes: Uint8Array;
  media_type?: string;
  binary: boolean;
}

/** One save from the editor, turned into a change set by the change screens. */
export interface FileWriteRecord {
  change_id: string;
  workspace_id: string;
  path: string;
  /** Absent when the save created the file. */
  before?: string;
  after: string;
  created_ms: number;
}

/** Everything the host keeps. Each change publishes the matching event. */
export class Store {
  readonly sessions = new Map<string, SessionRecord>();
  readonly approvals = new Map<string, Approval>();
  readonly jobs = new Map<string, Job>();
  readonly specs = new Map<string, Spec>();
  readonly blobs = new Map<string, Blob>();
  readonly services = new Map<ServiceName, ServiceStatus>(
    (["vm", "code", "desktop", "gateway"] as const).map((name) => [name, { name, state: "ready" }]),
  );
  readonly notifications = new Map<string, Notification>();
  readonly providers = new Map<string, Provider>(
    [DEFAULT_MODEL, FALLBACK_MODEL].map(({ provider_id }) => [
      provider_id,
      { provider_id, enabled: true, healthy: true },
    ]),
  );
  readonly plans = new Map<string, PlanRecord>();
  /** Every recorded model call, oldest first; the usage screens read it. */
  readonly usageCalls: UsageCall[] = [];
  /** Saves made with `file.write`, oldest first. */
  readonly fileWrites: FileWriteRecord[] = [];
  /** Called when the sessions or workers of a workspace change, for the `workspaces` topic. */
  onWorkspaceTouched: (workspaceId: string) => void = () => {};
  private readonly approvalListeners: ((approval: Approval) => void)[] = [];
  /** Tokens of the model calls made today. */
  tokens = 0;
  shuttingDown = false;
  private counter = 0;

  constructor(
    private readonly clock: Clock,
    private readonly bus: EventBus,
  ) {}

  now(): number {
    return this.clock.now();
  }

  id(prefix: string): string {
    return `${prefix}_${String(++this.counter).padStart(6, "0")}`;
  }

  status(): SystemStatusResult {
    return {
      phase: this.shuttingDown ? "shutting_down" : "ready",
      host_version: HOST_VERSION,
      services: [...this.services.values()],
    };
  }

  setService(name: ServiceName, state: ServiceState, reason?: string): void {
    const service: ServiceStatus = { name, state, ...(reason !== undefined && { reason }) };
    this.services.set(name, service);
    this.bus.publish("system", { type: "service.changed", data: service });
  }

  record(sessionId: string): SessionRecord {
    return this.sessions.get(sessionId) ?? fail("not_found", "Không tìm thấy phiên.");
  }

  addSession(
    fields: Partial<Session> & Pick<Session, "workspace_id" | "model_ref">,
  ): SessionRecord {
    const now = this.now();
    const session: Session = {
      session_id: this.id("ses"),
      mode: "normal",
      execution: "host",
      permission: "ask_risky",
      created_ms: now,
      updated_ms: now,
      ...fields,
    };
    const record: SessionRecord = { session, items: [], turns: [], todos: [] };
    this.sessions.set(session.session_id, record);
    this.bus.publish("sessions", { type: "session.created", data: session });
    this.onWorkspaceTouched(session.workspace_id);
    return record;
  }

  updateSession(record: SessionRecord, change: (session: Session) => void): Session {
    change(record.session);
    record.session.updated_ms = this.now();
    this.bus.publish(`session:${record.session.session_id}`, {
      type: "session.updated",
      data: record.session,
    });
    this.bus.publish("sessions", { type: "session.updated", data: record.session });
    return record.session;
  }

  deleteSession(record: SessionRecord): void {
    const { session_id, workspace_id } = record.session;
    this.sessions.delete(session_id);
    for (const entry of this.notifications.values()) {
      const target = entry.target;
      if (!entry.resolved && target?.type === "session" && target.session_id === session_id) {
        this.changeNotification(entry, { resolved: true });
      }
    }
    this.bus.publish("sessions", { type: "session.deleted", data: { session_id, workspace_id } });
    this.onWorkspaceTouched(workspace_id);
  }

  /** Keeps a finished or failed model call and tells the usage screens about it. */
  recordUsage(call: UsageCall): void {
    this.usageCalls.push(call);
    this.bus.publish("model", { type: "usage.recorded", data: call });
  }

  addItem(record: SessionRecord, body: ItemBody, complete = true, turnId?: string): Item {
    const item: Item = {
      item_id: this.id("itm"),
      created_ms: this.now(),
      complete,
      body,
      ...(turnId !== undefined && { turn_id: turnId }),
    };
    record.items.push(item);
    this.bus.publish(`session:${record.session.session_id}`, { type: "item.added", data: item });
    return item;
  }

  /** Appends to an assistant message or reasoning item. */
  appendText(record: SessionRecord, item: Item, text: string): void {
    if (item.body.type !== "assistant_message" && item.body.type !== "reasoning") return;
    item.body.text += text;
    this.bus.publish(`session:${record.session.session_id}`, {
      type: "item.text",
      data: { item_id: item.item_id, text },
    });
  }

  updateItem(record: SessionRecord, item: Item): void {
    this.bus.publish(`session:${record.session.session_id}`, { type: "item.updated", data: item });
  }

  updateTurn(record: SessionRecord, turn: Turn): void {
    const provider = this.providers.get(turn.model_ref.provider_id);
    if (provider && turn.state === "completed") provider.healthy = true;
    if (turn.state === "failed") {
      if (provider && turn.error?.code === "provider_error") provider.healthy = false;
      const { session_id, workspace_id, title } = record.session;
      this.notify({
        level: "error",
        title: `Lượt chạy bị lỗi${title ? `: ${title}` : ""}`,
        ...(turn.error && { body: turn.error.message }),
        workspace_id,
        target: { type: "session", session_id },
      });
    }
    this.bus.publish(`session:${record.session.session_id}`, { type: "turn.updated", data: turn });
  }

  setTodos(record: SessionRecord, todos: Todo[]): void {
    record.todos = todos;
    this.bus.publish(`session:${record.session.session_id}`, {
      type: "todo.updated",
      data: { todos },
    });
  }

  requestApproval(fields: Omit<Approval, "approval_id" | "state" | "created_ms">): Approval {
    const approval: Approval = {
      approval_id: this.id("apr"),
      state: "pending",
      created_ms: this.now(),
      ...fields,
    };
    this.approvals.set(approval.approval_id, approval);
    this.bus.publish("approval", { type: "approval.requested", data: approval });
    const { workspace_id, session_id } = approval.source;
    this.notify({
      level: "action_needed",
      title: "Cần bạn duyệt",
      body: approval.summary,
      ...(workspace_id !== undefined && { workspace_id }),
      target: {
        type: "approval",
        approval_id: approval.approval_id,
        ...(session_id !== undefined && { session_id }),
      },
    });
    return approval;
  }

  resolveApproval(approval: Approval, state: ApprovalState): void {
    approval.state = state;
    approval.decided_ms = this.now();
    this.bus.publish("approval", { type: "approval.resolved", data: approval });
    for (const entry of this.notifications.values()) {
      const target = entry.target;
      if (target?.type === "approval" && target.approval_id === approval.approval_id) {
        this.changeNotification(entry, { resolved: true });
      }
    }
    for (const listener of this.approvalListeners) listener(approval);
  }

  notify(
    fields: Omit<Notification, "notification_id" | "created_ms" | "read" | "resolved">,
  ): Notification {
    const entry: Notification = {
      notification_id: this.id("ntf"),
      created_ms: this.now(),
      read: false,
      resolved: false,
      ...fields,
    };
    this.notifications.set(entry.notification_id, entry);
    this.bus.publish("notification", { type: "notification.added", data: entry });
    return entry;
  }

  changeNotification(entry: Notification, change: Partial<Notification>): void {
    Object.assign(entry, change);
    this.bus.publish("notification", { type: "notification.updated", data: entry });
  }

  unreadCount(): number {
    let count = 0;
    for (const entry of this.notifications.values()) if (!entry.read) count += 1;
    return count;
  }

  onApprovalResolved(listener: (approval: Approval) => void): void {
    this.approvalListeners.push(listener);
  }

  putJob(job: Job): void {
    this.jobs.set(job.job_id, job);
    this.bus.publish(`job:${job.job_id}`, { type: "job.updated", data: job });
  }

  putBlob(bytes: Uint8Array, binary: boolean, mediaType?: string): string {
    const id = this.id("blob");
    this.blobs.set(id, {
      bytes,
      binary,
      ...(mediaType !== undefined && { media_type: mediaType }),
    });
    return id;
  }

  putText(text: string): string {
    return this.putBlob(new TextEncoder().encode(text), false, "text/plain");
  }
}
