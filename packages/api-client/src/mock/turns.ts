import type {
  Approval,
  ApprovalCategory,
  ApprovalDecision,
  ApiError,
  ContentBlock,
  Item,
  ModelCall,
  ModelRef,
  ToolKind,
  ToolStatus,
  Turn,
  UsageCall,
} from "../generated/types";
import type { CancelTimer, Clock } from "./clock";
import type { EventBus } from "./events";
import { fail, invalid } from "./fail";
import { recordCommand } from "./ns/vm";
import type { SessionRecord, Store } from "./state";

const APPROVAL_TIMEOUT_MS = 600_000;
export const MAX_FRAME_BYTES = 8 * 1024 * 1024;
const IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/** What a turn script waits for: some time, or the answer to an approval. */
export type Wait = number | Approval;
export type Step<T = void> = Generator<Wait, T, ApprovalDecision | undefined>;
export type Script = (run: TurnRun) => Step;

export interface ToolSpec {
  tool: string;
  title: string;
  kind: ToolKind;
  args: string;
  output: string;
  ms?: number;
  status?: "completed" | "failed";
  /** Set when the call must be approved first. */
  approval?: { category: ApprovalCategory; summary: string; command?: string; paths?: string[] };
}

/** Checks a message and keeps inline images as blobs, as the history returns them. */
export function acceptContent(store: Store, content: ContentBlock[]): ContentBlock[] {
  if (!Array.isArray(content) || content.length === 0) {
    invalid("content", "Tin nhắn không có nội dung.");
  }
  if (JSON.stringify(content).length > MAX_FRAME_BYTES) {
    fail("frame_too_large", "Tin nhắn lớn hơn giới hạn một khung.");
  }
  return content.map((block, index) => {
    if (block.type !== "image") return block;
    if (!IMAGE_TYPES.includes(block.media_type)) {
      invalid(`content[${index}].media_type`, "Định dạng ảnh không được hỗ trợ.");
    }
    if (block.source.kind !== "inline") return block;
    const bytes = Uint8Array.from(atob(block.source.base64), (char) => char.charCodeAt(0));
    const blob_id = store.putBlob(bytes, true, block.media_type);
    return { ...block, source: { kind: "blob" as const, blob_id } };
  });
}

export const textOf = (content: ContentBlock[]): string =>
  content.map((block) => (block.type === "text" ? block.text : "")).join(" ").trim();

/** One running turn: its script and what the script may do. */
export class TurnRun {
  readonly steering: string[] = [];
  private script: Step | undefined;
  private cancelTimer: CancelTimer | undefined;
  private waitingFor: Approval | undefined;

  constructor(
    private readonly engine: TurnEngine,
    readonly record: SessionRecord,
    readonly turn: Turn,
  ) {}

  get store(): Store {
    return this.engine.store;
  }

  get random(): () => number {
    return this.engine.random;
  }

  get hooks(): TurnEngine["hooks"] {
    return this.engine.hooks;
  }

  start(script: Step): void {
    this.script = script;
    this.cancelTimer = this.engine.clock.schedule(0, () => this.begin());
  }

  *reasoning(text: string): Step {
    yield* this.stream("reasoning", text);
  }

  *answer(markdown: string): Step {
    yield* this.stream("assistant_message", markdown);
  }

  *tool(spec: ToolSpec): Step<boolean> {
    const toolCallId = this.store.id("call");
    const item = this.store.addItem(
      this.record,
      {
        type: "tool_call",
        tool_call_id: toolCallId,
        tool: spec.tool,
        title: spec.title,
        kind: spec.kind,
        status: "pending",
        args_preview: spec.args,
      },
      false,
      this.turn.turn_id,
    );
    yield 200;
    if (spec.approval && !this.engine.remembered.has(spec.approval.command ?? spec.args)) {
      this.setTool(item, "waiting_approval");
      const decision = yield this.ask(toolCallId, spec);
      if (decision !== "allow") {
        this.setTool(item, "denied", "Người dùng không cho phép.");
        return false;
      }
    }
    this.setTool(item, "running");
    yield spec.ms ?? 600;
    this.setTool(item, spec.status ?? "completed", spec.output);
    this.recordHostCommand(spec, toolCallId);
    return spec.status !== "failed";
  }

  modelCall(state: ModelCall["state"], extra: Partial<ModelCall> = {}): void {
    if (extra.usage) {
      const now = this.store.now();
      const call: UsageCall = {
        call_id: this.store.id("call"),
        provider_id: this.turn.model_ref.provider_id,
        model_id: this.turn.model_ref.model_id,
        caller: { kind: "main" },
        session_id: this.record.session.session_id,
        turn_id: this.turn.turn_id,
        attempts: [this.turn.model_ref],
        started_ms: now,
        ended_ms: now,
        duration_ms: 0,
        usage: extra.usage,
        ok: state !== "failed",
      };
      this.store.recordUsage(call);
    }
    this.engine.bus.publish(`session:${this.record.session.session_id}`, {
      type: "model_call.updated",
      data: {
        call_id: `call_model_${this.turn.turn_id}`,
        provider_id: this.turn.model_ref.provider_id,
        model_id: this.turn.model_ref.model_id,
        state,
        attempt: 1,
        ...extra,
      },
    });
  }

  failover(model: ModelRef, note: string): void {
    this.turn.model_ref = model;
    this.engine.bus.publish(`session:${this.record.session.session_id}`, {
      type: "routing.decided",
      data: { turn_id: this.turn.turn_id, chosen: model, cause: "failover", note },
    });
    this.store.updateTurn(this.record, this.turn);
  }

  fail(error: ApiError): void {
    this.turn.error = error;
    this.finish("failed");
  }

  cancel(): void {
    this.turn.state = "cancelling";
    this.store.updateTurn(this.record, this.turn);
    this.stop("cancelled");
    this.finish("cancelled");
  }

  /** The host went away in the middle of the turn. */
  interrupt(): void {
    this.stop("cancelled");
    this.finish("interrupted");
  }

  decided(approval: Approval, decision: ApprovalDecision): void {
    if (this.waitingFor !== approval) return;
    this.waitingFor = undefined;
    this.cancelTimer?.();
    this.cancelTimer = this.engine.clock.schedule(0, () => this.resume(decision));
  }

  private begin(): void {
    this.turn.state = "running";
    this.turn.started_ms = this.store.now();
    this.store.updateTurn(this.record, this.turn);
    this.resume();
  }

  private resume(decision?: ApprovalDecision): void {
    const next = this.script?.next(decision);
    if (!next) return;
    if (next.done) {
      if (this.turn.state === "running") this.finish("completed");
      return;
    }
    const wait = next.value;
    if (typeof wait === "number") {
      this.cancelTimer = this.engine.clock.schedule(wait, () => this.resume());
      return;
    }
    this.waitingFor = wait;
    this.cancelTimer = this.engine.clock.schedule(APPROVAL_TIMEOUT_MS, () => {
      this.waitingFor = undefined;
      this.store.resolveApproval(wait, "expired");
      this.resume("deny");
    });
  }

  private recordHostCommand(spec: ToolSpec, toolCallId: string): void {
    if (spec.tool !== "run_command") return;
    let command = spec.args;
    try {
      const parsed = JSON.parse(spec.args) as { command?: unknown };
      if (parsed && typeof parsed.command === "string") command = parsed.command;
    } catch {
      // A plain command line, as the sample scripts write it.
    }
    if (!command.trim()) return;
    const failed = spec.status === "failed";
    const vmId = this.record.session.execution === "vm" ? this.record.session.session_id : "host";
    const data = recordCommand(this.store, vmId, {
      sessionId: this.record.session.session_id,
      worker: this.record.session.title ?? "Phiên mới",
      command,
      ok: !failed,
      exitCode: failed ? 1 : 0,
      toolCallId,
    });
    this.engine.bus.publish(`vm:${vmId}`, { type: "vm.activity_added", data });
  }

  private ask(toolCallId: string, spec: ToolSpec): Approval {
    const { category, summary, command, paths } = spec.approval as NonNullable<ToolSpec["approval"]>;
    return this.store.requestApproval({
      category,
      summary,
      paths: paths ?? [],
      can_remember: true,
      expires_ms: this.store.now() + APPROVAL_TIMEOUT_MS,
      source: {
        workspace_id: this.record.session.workspace_id,
        session_id: this.record.session.session_id,
        turn_id: this.turn.turn_id,
        tool_call_id: toolCallId,
      },
      ...(command !== undefined && { command }),
    });
  }

  private *stream(type: "assistant_message" | "reasoning", text: string): Step {
    const body =
      type === "reasoning" ? { type, text: "" } : { type, text: "", spoken: false as const };
    const item = this.store.addItem(this.record, body, false, this.turn.turn_id);
    for (let at = 0; at < text.length; ) {
      yield 60;
      const size = 8 + Math.floor(this.random() * 24);
      this.store.appendText(this.record, item, text.slice(at, at + size));
      at += size;
    }
    item.complete = true;
    this.store.updateItem(this.record, item);
  }

  private setTool(item: Item, status: ToolStatus, output?: string): void {
    if (item.body.type !== "tool_call") return;
    item.body.status = status;
    if (output !== undefined) {
      item.body.output_preview = output.slice(0, 400);
      item.body.output = this.store.putText(output);
    }
    item.complete = !["pending", "waiting_approval", "running"].includes(status);
    this.store.updateItem(this.record, item);
  }

  private stop(toolStatus: ToolStatus): void {
    this.cancelTimer?.();
    // Lets the script run its `finally` blocks.
    this.script?.return();
    this.script = undefined;
    if (this.waitingFor) this.store.resolveApproval(this.waitingFor, "cancelled");
    this.waitingFor = undefined;
    for (const item of this.record.items) {
      if (item.complete || item.turn_id !== this.turn.turn_id) continue;
      if (item.body.type === "tool_call") this.setTool(item, toolStatus);
      else {
        if (item.body.type === "subagent") item.body.state = "cancelled";
        item.complete = true;
        this.store.updateItem(this.record, item);
      }
    }
  }

  private finish(state: "completed" | "failed" | "cancelled" | "interrupted"): void {
    this.script = undefined;
    this.turn.state = state;
    this.turn.finished_ms = this.store.now();
    this.engine.runs.delete(this.turn.turn_id);
    this.store.updateTurn(this.record, this.turn);
    this.store.updateSession(this.record, (session) => {
      delete session.active_turn_id;
      session.last_turn_state = state;
    });
  }
}

export class TurnEngine {
  readonly runs = new Map<string, TurnRun>();
  /** Tool calls the user allowed with `remember`. */
  readonly remembered = new Set<string>();

  constructor(
    readonly clock: Clock,
    readonly bus: EventBus,
    readonly store: Store,
    readonly random: () => number,
    readonly hooks: { disconnectOnce(): void },
    private readonly script: Script,
  ) {}

  /** Refuses to start while another turn holds the workspace. */
  ensureFree(workspaceId: string): void {
    for (const run of this.runs.values()) {
      if (run.record.session.workspace_id === workspaceId) {
        fail("workspace_busy", "Một lượt khác đang giữ workspace.", { turn_id: run.turn.turn_id });
      }
    }
  }

  start(record: SessionRecord, content: ContentBlock[], modelRef?: ModelRef): Turn {
    this.ensureFree(record.session.workspace_id);
    const accepted = acceptContent(this.store, content);
    const turn: Turn = {
      turn_id: this.store.id("trn"),
      session_id: record.session.session_id,
      state: "queued",
      model_ref: modelRef ?? record.session.model_ref,
    };
    record.turns.push(turn);
    this.store.updateSession(record, (session) => {
      session.active_turn_id = turn.turn_id;
      session.model_ref = turn.model_ref;
      const title = textOf(accepted).slice(0, 60);
      if (session.title === undefined && title) session.title = title;
    });
    this.store.updateTurn(record, turn);
    this.store.addItem(
      record,
      { type: "user_message", content: accepted, origin: "user", spoken: false },
      true,
      turn.turn_id,
    );
    this.run(record, turn);
    return turn;
  }

  /** Continues an interrupted turn. */
  resume(record: SessionRecord, turnId: string): Turn {
    const turn = record.turns.find((entry) => entry.turn_id === turnId);
    if (!turn) fail("not_found", "Không tìm thấy lượt.");
    if (turn.state !== "interrupted") {
      fail("invalid_state", "Lượt này không bị gián đoạn.", { state: turn.state });
    }
    this.ensureFree(record.session.workspace_id);
    turn.state = "queued";
    delete turn.finished_ms;
    this.store.updateSession(record, (session) => {
      session.active_turn_id = turn.turn_id;
    });
    this.store.updateTurn(record, turn);
    this.run(record, turn);
    return turn;
  }

  interruptAll(): void {
    for (const run of Array.from(this.runs.values())) run.interrupt();
  }

  private run(record: SessionRecord, turn: Turn): void {
    const run = new TurnRun(this, record, turn);
    this.runs.set(turn.turn_id, run);
    run.start(this.script(run));
  }
}
