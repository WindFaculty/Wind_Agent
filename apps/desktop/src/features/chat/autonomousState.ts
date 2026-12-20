// Suy trạng thái phân tích & kiểm chứng của phiên (đặc biệt chế độ Autonomous M4)
// thuần từ SessionRecord ở frontend, đồng bộ mô hình workflow.rs & context/mod.rs.

import type { SessionMode, TokenUsage } from "../../generated/protocol";
import type {
  ChatItemState,
  RoutingDecision,
  SessionRecord,
  SubagentState,
  ToolCallState,
} from "../../state/sessionStore";
import { parseExitCode } from "./turnFormat";

export type AutonomousPhase =
  | "orient"
  | "matrix"
  | "reproduce"
  | "implement"
  | "verify"
  | "review"
  | "done";

export const AUTONOMOUS_PHASES: readonly AutonomousPhase[] = [
  "orient",
  "matrix",
  "reproduce",
  "implement",
  "verify",
  "review",
  "done",
];

export type TodoItemStatus =
  | "pending"
  | "in_progress"
  | "completed"
  | "blocked"
  | "cancelled";

export type SpecRowKind =
  | "spec"
  | "falsy"
  | "whitespace"
  | "namespace"
  | "error"
  | "api"
  | "entry"
  | "unsupported"
  | "interaction"
  | "regression";

export interface AutonomousSpecRow {
  id: string;
  text?: string;
  specRef?: string;
  expected?: string;
  probe?: string;
  kind?: SpecRowKind;
  status: TodoItemStatus;
  exemption?: string;
  reason?: string;
  covered?: boolean;
}

export interface ChecklistItemView {
  id: string;
  text: string;
  status: TodoItemStatus;
  covers: string[];
  reason?: string;
}

export type CheckOutcomeStatus = "pass" | "fail" | "masked" | "running" | "cancelled";

export interface VerificationCheckView {
  toolCallId: string;
  seq: number;
  tool: string;
  command: string;
  status: CheckOutcomeStatus;
  exitCode: number | null;
  masked: boolean;
  outputPreview?: string;
}

export type ReviewVerdictKind = "ready" | "fix-first" | "invalid";

export interface ReviewSummaryView {
  seq: number;
  rev: number;
  verdict: ReviewVerdictKind;
  findingsCount: number;
  dropped: number;
  preExisting: number;
  timeout: boolean;
  rawPath?: string;
}

export interface SubmissionSummaryView {
  seq: number;
  status: "accepted" | "rejected" | "pending";
  summary?: string;
  verified?: number;
  unverified?: number;
  specSilent?: number;
  blocked?: number;
  outputPreview?: string;
}

export interface GoalView {
  text: string;
  attachments: string[];
}

export interface SessionTokenTotals {
  input: number;
  output: number;
  reasoning: number;
  cache: number;
  calls: number;
}

export interface AutonomousThresholds {
  prepare: number;
  compact: number;
  hard: number;
}

export interface SessionWorkbenchTelemetry {
  goal: GoalView | null;
  phase: AutonomousPhase;
  hasWorkflowActivity: boolean;
  specRows: AutonomousSpecRow[];
  specTotalCount: number;
  specCoveredCount: number;
  specOpenIds: string[];
  specTruncated: boolean;
  checklist: ChecklistItemView[];
  scratchpad?: { text: string; truncated: boolean; seq: number };
  checks: VerificationCheckView[];
  passChecksCount: number;
  failChecksCount: number;
  review?: ReviewSummaryView;
  submission?: SubmissionSummaryView;
  changedFiles: string[];
  staleFiles: string[];
  latestRouting?: RoutingDecision;
  sessionTokens: SessionTokenTotals;
  subagents: SubagentState[];
  hookCount: number;
  rewindCount: number;
}

const VALID_STATUS = new Set<TodoItemStatus>([
  "pending",
  "in_progress",
  "completed",
  "blocked",
  "cancelled",
]);

const VALID_KIND = new Set<SpecRowKind>([
  "spec",
  "falsy",
  "whitespace",
  "namespace",
  "error",
  "api",
  "entry",
  "unsupported",
  "interaction",
  "regression",
]);

const EDIT_TOOLS = new Set(["edit", "write_file", "apply_patch"]);
const CHECK_TOOLS = new Set(["run_probe", "run_tests", "run_command"]);

function asStatus(value: unknown): TodoItemStatus | undefined {
  if (typeof value === "string" && VALID_STATUS.has(value as TodoItemStatus)) {
    return value as TodoItemStatus;
  }
  return undefined;
}

function asKind(value: unknown): SpecRowKind | undefined {
  if (typeof value === "string" && VALID_KIND.has(value as SpecRowKind)) {
    return value as SpecRowKind;
  }
  return undefined;
}

function nonEmptyString(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Nhận diện lệnh bị che mã thoát (khớp verification.rs::is_masked_command). */
export function isMaskedCommand(command: string): boolean {
  const normalized = command.trim();
  if (normalized.length === 0) return false;
  return (
    /\|\s*(?:tail|head|grep|rg|sed|awk|tee|cat|less|more)\b/i.test(normalized) ||
    /\|\|\s*(?:true|:)\b/i.test(normalized) ||
    /;\s*(?:true|:)\s*$/i.test(normalized) ||
    /\|\s*Select-Object\b/i.test(normalized)
  );
}

/** Tính ngưỡng nén Autonomous khớp Thresholds::for_policy trong context/mod.rs. */
export function autonomousThresholds(contextWindow: number | undefined): AutonomousThresholds {
  const windowSize = contextWindow && contextWindow > 0 ? contextWindow : 128_000;
  const reserve = windowSize <= 131_072 ? 16_000 : 6_000;
  const maxHard = Math.max(20_000, windowSize - reserve);
  if (windowSize < 200_000) {
    const hard = maxHard;
    const compact = Math.min(hard, Math.floor((maxHard * 85) / 100));
    const prepare = Math.min(compact - 10_000, Math.floor((maxHard * 60) / 100));
    return { prepare: Math.max(0, prepare), compact, hard };
  }
  const hard = Math.min(150_000, maxHard);
  const compact = Math.min(130_000, hard);
  const prepare = Math.min(90_000, Math.max(0, compact - 10_000));
  return { prepare, compact, hard };
}

/** Trích các object hoàn chỉnh trong một mảng JSON có thể bị cắt giữa chừng (400 ký tự). */
function extractPartialArrayObjects(raw: string, key: string): Record<string, unknown>[] {
  const keyPattern = new RegExp(`"${key}"\\s*:\\s*\\[`);
  const match = keyPattern.exec(raw);
  if (!match) return [];
  const out: Record<string, unknown>[] = [];
  let index = match.index + match[0].length;
  let inString = false;
  let escaped = false;
  let depth = 0;
  let objectStart = -1;

  while (index < raw.length) {
    const ch = raw[index];
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      index += 1;
      continue;
    }
    if (ch === '"') {
      inString = true;
    } else if (ch === "{") {
      if (depth === 0) objectStart = index;
      depth += 1;
    } else if (ch === "}") {
      depth -= 1;
      if (depth === 0 && objectStart !== -1) {
        const slice = raw.slice(objectStart, index + 1);
        try {
          const parsed: unknown = JSON.parse(slice);
          if (isObject(parsed)) out.push(parsed);
        } catch {
          // Bỏ object không hợp lệ.
        }
        objectStart = -1;
      }
    } else if (ch === "]" && depth === 0) {
      break;
    }
    index += 1;
  }
  return out;
}

/** Trích chuỗi giá trị của trường JSON đơn (hỗ trợ chuỗi bị cắt ngang). */
function extractJsonStringField(raw: string, key: string): { value: string; truncated: boolean } | null {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (isObject(parsed) && typeof parsed[key] === "string") {
      return { value: parsed[key], truncated: false };
    }
  } catch {
    // Fallback sang bộ quét chuỗi chịu cắt ngang bên dưới.
  }
  const keyPattern = new RegExp(`"${key}"\\s*:\\s*"`);
  const match = keyPattern.exec(raw);
  if (!match) return null;
  let index = match.index + match[0].length;
  let result = "";
  let escaped = false;
  while (index < raw.length) {
    const ch = raw[index] as string;
    if (escaped) {
      switch (ch) {
        case "n":
          result += "\n";
          break;
        case "r":
          result += "\r";
          break;
        case "t":
          result += "\t";
          break;
        case '"':
          result += '"';
          break;
        case "\\":
          result += "\\";
          break;
        case "u": {
          const hex = raw.slice(index + 1, index + 5);
          if (/^[0-9a-fA-F]{4}$/.test(hex)) {
            result += String.fromCharCode(Number.parseInt(hex, 16));
            index += 4;
          }
          break;
        }
        default:
          result += ch;
      }
      escaped = false;
      index += 1;
      continue;
    }
    if (ch === "\\") {
      escaped = true;
      index += 1;
      continue;
    }
    if (ch === '"') {
      return { value: result, truncated: false };
    }
    result += ch;
    index += 1;
  }
  return result.length > 0 ? { value: result, truncated: true } : null;
}

function applySpecRowPatch(
  rowsById: Map<string, AutonomousSpecRow>,
  order: string[],
  raw: Record<string, unknown>,
  isUpdate: boolean,
): void {
  const id = nonEmptyString(raw.id);
  if (!id) return;
  const existing = rowsById.get(id);
  const next: AutonomousSpecRow = existing
    ? { ...existing }
    : {
        id,
        status: asStatus(raw.status) ?? "pending",
      };
  if (!existing) order.push(id);

  const patchString = (
    field: "text" | "specRef" | "expected" | "probe" | "exemption" | "reason",
    rawValue: unknown,
  ) => {
    if (typeof rawValue !== "string") return;
    const trimmed = rawValue.trim();
    if (trimmed.length === 0) {
      if (isUpdate) delete next[field];
    } else {
      next[field] = trimmed;
    }
  };

  patchString("text", raw.text);
  patchString("specRef", raw.spec_ref);
  patchString("expected", raw.expected);
  patchString("probe", raw.probe ?? raw.verify);
  patchString("exemption", raw.exemption);
  patchString("reason", raw.reason);

  const kind = asKind(raw.kind);
  if (kind) next.kind = kind;
  const status = asStatus(raw.status);
  if (status) next.status = status;

  rowsById.set(id, next);
}

interface ParsedSpecOutput {
  totalRows?: number;
  coveredCount?: number;
  openIds?: string[];
  appliedIds: string[];
  removedIds: string[];
}

function parseSpecOutput(output: string | undefined): ParsedSpecOutput | null {
  if (!output) return null;
  const totalMatch = /Spec updated:\s*(\d+)\s+rows?/i.exec(output);
  const workflowMatch = /Workflow:\s*(\d+)\s*\/\s*(\d+)\s+covered;\s*open\s+([^\n]+)/i.exec(output);
  const appliedMatch = /Applied\s+([^.\n]+)\./i.exec(output);
  const removedMatch = /Removed\s+([^.\n]+)\./i.exec(output);
  if (!totalMatch && !workflowMatch && !appliedMatch) return null;

  const parseIdList = (text: string | undefined): string[] => {
    if (!text) return [];
    const cleaned = text.trim();
    if (cleaned.toLowerCase() === "none" || cleaned.length === 0) return [];
    return cleaned
      .split(",")
      .map((part) => part.trim())
      .filter((part) => part.length > 0 && part.toLowerCase() !== "none");
  };

  return {
    ...(totalMatch ? { totalRows: Number(totalMatch[1]) } : {}),
    ...(workflowMatch
      ? {
          coveredCount: Number(workflowMatch[1]),
          totalRows: Number(workflowMatch[2]),
          openIds: parseIdList(workflowMatch[3]),
        }
      : {}),
    appliedIds: parseIdList(appliedMatch?.[1]),
    removedIds: parseIdList(removedMatch?.[1]),
  };
}

function parseReviewMarker(seq: number, output: string | undefined): ReviewSummaryView | null {
  if (!output) return null;
  const line = output
    .split(/\r?\n/)
    .find((entry) => entry.trim().startsWith("REVIEW "));
  if (!line) return null;
  const revMatch = /\brev=(\d+)/.exec(line);
  const verdictMatch = /\bverdict=(ready|fix-first|invalid)/.exec(line);
  if (!revMatch || !verdictMatch) return null;
  const findingsMatch = /\bfindings=(\d+)/.exec(line);
  const droppedMatch = /\bdropped=(\d+)/.exec(line);
  const preExistingMatch = /\bpre_existing=(\d+)/.exec(line);
  const timeoutMatch = /\btimeout=(true|false)/.exec(line);
  const rawMatch = /\braw=([^\s]+)/.exec(line);
  return {
    seq,
    rev: Number(revMatch[1]),
    verdict: verdictMatch[1] as ReviewVerdictKind,
    findingsCount: findingsMatch ? Number(findingsMatch[1]) : 0,
    dropped: droppedMatch ? Number(droppedMatch[1]) : 0,
    preExisting: preExistingMatch ? Number(preExistingMatch[1]) : 0,
    timeout: timeoutMatch?.[1] === "true",
    ...(rawMatch?.[1] ? { rawPath: rawMatch[1] } : {}),
  };
}

function parseSubmitOutput(
  seq: number,
  tool: ToolCallState,
): SubmissionSummaryView {
  const summaryField = tool.argsPreview
    ? extractJsonStringField(tool.argsPreview, "summary")
    : null;
  const status: SubmissionSummaryView["status"] =
    tool.status === "completed"
      ? "accepted"
      : tool.status === "failed"
        ? "rejected"
        : "pending";
  const output = tool.outputPreview;
  const countsMatch = output
    ? /Submission accepted:\s*(\d+)\s+verified,\s*(\d+)\s+unverified,\s*(\d+)\s+spec-silent,\s*(\d+)\s+blocked/i.exec(
        output,
      )
    : null;
  return {
    seq,
    status,
    ...(summaryField ? { summary: summaryField.value } : {}),
    ...(countsMatch
      ? {
          verified: Number(countsMatch[1]),
          unverified: Number(countsMatch[2]),
          specSilent: Number(countsMatch[3]),
          blocked: Number(countsMatch[4]),
        }
      : {}),
    ...(output ? { outputPreview: output } : {}),
  };
}

function toolCommandText(tool: ToolCallState): string {
  if (tool.argsPreview) {
    const command = extractJsonStringField(tool.argsPreview, "command");
    if (command && command.value.trim().length > 0) return command.value.trim();
  }
  const title = tool.title.trim();
  const prefix = `${tool.tool}:`;
  if (title.toLowerCase().startsWith(prefix.toLowerCase())) {
    return title.slice(prefix.length).trim() || title;
  }
  return title || tool.tool;
}

function toolPathText(tool: ToolCallState): string | undefined {
  if (tool.argsPreview) {
    const direct = extractJsonStringField(tool.argsPreview, "path");
    if (direct && direct.value.trim().length > 0) return direct.value.trim();
    const filePath = extractJsonStringField(tool.argsPreview, "file_path");
    if (filePath && filePath.value.trim().length > 0) return filePath.value.trim();
  }
  const title = tool.title.trim();
  const prefix = `${tool.tool}:`;
  if (title.toLowerCase().startsWith(prefix.toLowerCase())) {
    const rest = title.slice(prefix.length).trim();
    if (rest.length > 0) return rest;
  }
  return undefined;
}

function extractGoal(session: SessionRecord): GoalView | null {
  for (const turn of session.turns) {
    for (const itemId of turn.itemIds) {
      const item = session.items[itemId];
      if (!item || item.kind !== "user" || !item.content) continue;
      const textParts: string[] = [];
      const attachments: string[] = [];
      for (const block of item.content) {
        if (block.type === "text" && block.text.trim().length > 0) {
          textParts.push(block.text.trim());
        } else if (block.type === "file") {
          attachments.push(block.path);
        }
      }
      if (textParts.length > 0 || attachments.length > 0) {
        return { text: textParts.join("\n\n"), attachments };
      }
    }
  }
  return null;
}

function chronologicalItems(session: SessionRecord): ChatItemState[] {
  return Object.values(session.items).sort((left, right) => left.seq - right.seq);
}

function deriveChecklist(
  session: SessionRecord,
  orderedItems: readonly ChatItemState[],
): ChecklistItemView[] {
  const rowsById = new Map<string, ChecklistItemView>();
  let order: string[] = [];

  for (const item of orderedItems) {
    if (item.kind !== "tool" || !item.tool) continue;
    const tool = item.tool;
    if (tool.tool !== "todo_write" || tool.status === "failed") continue;
    if (!tool.argsPreview) continue;

    let parsedItems: Record<string, unknown>[] = [];
    let parsedUpdates: Record<string, unknown>[] = [];
    try {
      const parsed: unknown = JSON.parse(tool.argsPreview);
      if (isObject(parsed)) {
        if (Array.isArray(parsed.items)) {
          parsedItems = parsed.items.filter(isObject);
        }
        if (Array.isArray(parsed.update)) {
          parsedUpdates = parsed.update.filter(isObject);
        }
      }
    } catch {
      parsedItems = extractPartialArrayObjects(tool.argsPreview, "items");
      parsedUpdates = extractPartialArrayObjects(tool.argsPreview, "update");
    }

    if (parsedItems.length > 0) {
      rowsById.clear();
      order = [];
      parsedItems.forEach((raw, index) => {
        const text = nonEmptyString(raw.text);
        if (!text) return;
        const id = nonEmptyString(raw.id) ?? `T${index + 1}`;
        const status = asStatus(raw.status) ?? "pending";
        const covers = Array.isArray(raw.covers)
          ? raw.covers
              .filter((entry): entry is string => typeof entry === "string" && entry.trim().length > 0)
              .map((entry) => entry.trim())
          : [];
        const reason = nonEmptyString(raw.reason);
        rowsById.set(id, {
          id,
          text,
          status,
          covers,
          ...(reason ? { reason } : {}),
        });
        order.push(id);
      });
    }

    for (const raw of parsedUpdates) {
      const id = nonEmptyString(raw.id);
      if (!id) continue;
      const existing = rowsById.get(id);
      if (!existing) continue;
      const status = asStatus(raw.status);
      const text = nonEmptyString(raw.text);
      const reason = nonEmptyString(raw.reason);
      rowsById.set(id, {
        ...existing,
        ...(status ? { status } : {}),
        ...(text ? { text } : {}),
        ...(reason ? { reason } : {}),
      });
    }
  }

  // `session.todo` đến từ SessionUpdate::TodoUpdated (không bị cắt 400 ký tự),
  // luôn là nguồn chính về đủ số lượng & trạng thái hoàn thành; ghép thêm id/status/covers từ todo_write.
  if (session.todo.length > 0) {
    const parsedList = order
      .map((id) => rowsById.get(id))
      .filter((entry): entry is ChecklistItemView => entry !== undefined);
    return session.todo.map((todo, index) => {
      const matched =
        parsedList[index]?.text === todo.text
          ? parsedList[index]
          : parsedList.find((candidate) => candidate.text === todo.text);
      if (matched) {
        const status: TodoItemStatus = todo.done
          ? "completed"
          : matched.status === "completed"
            ? "pending"
            : matched.status;
        return { ...matched, status };
      }
      return {
        id: `T${index + 1}`,
        text: todo.text,
        status: todo.done ? "completed" : "pending",
        covers: [],
      };
    });
  }

  return order
    .map((id) => rowsById.get(id))
    .filter((entry): entry is ChecklistItemView => entry !== undefined);
}

function aggregateTokens(session: SessionRecord): SessionTokenTotals {
  let input = 0;
  let output = 0;
  let reasoning = 0;
  let cache = 0;
  let calls = 0;
  for (const turn of session.turns) {
    for (const call of turn.calls) {
      calls += 1;
      const usage: TokenUsage | undefined = call.usage;
      if (!usage) continue;
      input += Number(usage.input_tokens);
      output += Number(usage.output_tokens);
      reasoning += Number(usage.reasoning_tokens);
      cache += Number(usage.cache_tokens);
    }
  }
  return { input, output, reasoning, cache, calls };
}

function latestRoutingOf(session: SessionRecord): RoutingDecision | undefined {
  for (let i = session.turns.length - 1; i >= 0; i -= 1) {
    const turn = session.turns[i];
    if (!turn) continue;
    const note = turn.routingNotes?.at(-1);
    if (note) return note;
    if (turn.routing) return turn.routing;
  }
  return undefined;
}

/**
 * Suy toàn bộ thông số hiển thị cho khung bên phải của Workbench từ SessionRecord.
 * Hàm thuần, không tác dụng phụ, dùng được cả trong unit test.
 */
export function deriveSessionTelemetry(
  session: SessionRecord | undefined,
  mode?: SessionMode,
): SessionWorkbenchTelemetry {
  if (!session) {
    return {
      goal: null,
      phase: "orient",
      hasWorkflowActivity: mode === "autonomous",
      specRows: [],
      specTotalCount: 0,
      specCoveredCount: 0,
      specOpenIds: [],
      specTruncated: false,
      checklist: [],
      checks: [],
      passChecksCount: 0,
      failChecksCount: 0,
      changedFiles: [],
      staleFiles: [],
      sessionTokens: { input: 0, output: 0, reasoning: 0, cache: 0, calls: 0 },
      subagents: [],
      hookCount: 0,
      rewindCount: 0,
    };
  }

  const ordered = chronologicalItems(session);
  const goal = extractGoal(session);
  const specMap = new Map<string, AutonomousSpecRow>();
  const specOrder: string[] = [];
  let specTruncated = false;
  let lastSpecSeq: number | undefined;
  let reportedSpecTotal: number | undefined;
  let reportedSpecCovered: number | undefined;
  let reportedOpenIds: string[] | undefined;

  let scratchpad: { text: string; truncated: boolean; seq: number } | undefined;
  const checks: VerificationCheckView[] = [];
  let lastGreenCheckSeq: number | undefined;
  let lastCheckSeq: number | undefined;
  let lastEditSeq: number | undefined;
  const editSeqByFile = new Map<string, number>();
  let review: ReviewSummaryView | undefined;
  let submission: SubmissionSummaryView | undefined;
  const subagents: SubagentState[] = [];

  for (const item of ordered) {
    if (item.kind === "subagent" && item.subagent) {
      subagents.push(item.subagent);
      continue;
    }
    if (item.kind !== "tool" || !item.tool) continue;
    const tool = item.tool;

    // 1. spec_write
    if (tool.tool === "spec_write" && tool.status !== "failed") {
      lastSpecSeq = item.seq;
      if (tool.argsPreview) {
        let parsedFull = false;
        try {
          const parsed: unknown = JSON.parse(tool.argsPreview);
          if (isObject(parsed)) {
            parsedFull = true;
            if (Array.isArray(parsed.rows)) {
              for (const row of parsed.rows) {
                if (isObject(row)) applySpecRowPatch(specMap, specOrder, row, false);
              }
            }
            if (Array.isArray(parsed.update)) {
              for (const row of parsed.update) {
                if (isObject(row)) applySpecRowPatch(specMap, specOrder, row, true);
              }
            }
            if (Array.isArray(parsed.remove)) {
              for (const id of parsed.remove) {
                if (typeof id === "string" && id.trim().length > 0) {
                  specMap.delete(id.trim());
                }
              }
            }
          }
        } catch {
          parsedFull = false;
        }
        if (!parsedFull) {
          specTruncated = true;
          for (const row of extractPartialArrayObjects(tool.argsPreview, "rows")) {
            applySpecRowPatch(specMap, specOrder, row, false);
          }
          for (const row of extractPartialArrayObjects(tool.argsPreview, "update")) {
            applySpecRowPatch(specMap, specOrder, row, true);
          }
        }
      }
      const parsedOut = parseSpecOutput(tool.outputPreview);
      if (parsedOut) {
        if (parsedOut.totalRows !== undefined) reportedSpecTotal = parsedOut.totalRows;
        if (parsedOut.coveredCount !== undefined) reportedSpecCovered = parsedOut.coveredCount;
        if (parsedOut.openIds !== undefined) reportedOpenIds = parsedOut.openIds;
        for (const removedId of parsedOut.removedIds) {
          specMap.delete(removedId);
        }
        // Nếu hàng bị cắt ở argsPreview nhưng xuất hiện trong Applied / open, tạo khung tối thiểu theo id.
        for (const id of [...parsedOut.appliedIds, ...(parsedOut.openIds ?? [])]) {
          if (!specMap.has(id)) {
            specOrder.push(id);
            specMap.set(id, { id, status: "pending" });
          }
        }
      }
      continue;
    }

    // 2. scratchpad_write
    if (tool.tool === "scratchpad_write" && tool.status !== "failed" && tool.argsPreview) {
      const extracted = extractJsonStringField(tool.argsPreview, "text");
      if (extracted) {
        if (extracted.value.trim().length === 0) {
          scratchpad = undefined;
        } else {
          scratchpad = {
            text: extracted.value,
            truncated: extracted.truncated,
            seq: item.seq,
          };
        }
      }
      continue;
    }

    // 3. Edits (edit / write_file / apply_patch)
    if (EDIT_TOOLS.has(tool.tool) && tool.status === "completed") {
      lastEditSeq = item.seq;
      const path = toolPathText(tool);
      if (path) editSeqByFile.set(path, item.seq);
      continue;
    }

    // 4. Verification commands (run_probe / run_tests / run_command)
    if (CHECK_TOOLS.has(tool.tool)) {
      const command = toolCommandText(tool);
      const masked = isMaskedCommand(command);
      const exitCode = parseExitCode(tool.outputPreview);
      let status: CheckOutcomeStatus;
      if (tool.status === "pending" || tool.status === "running") {
        status = "running";
      } else if (tool.status === "cancelled" || tool.status === "denied") {
        status = "cancelled";
      } else if (masked) {
        status = "masked";
      } else if (tool.status === "failed" || (exitCode !== null && exitCode !== 0)) {
        status = "fail";
      } else {
        status = "pass";
      }
      lastCheckSeq = item.seq;
      if (status === "pass") lastGreenCheckSeq = item.seq;
      checks.push({
        toolCallId: tool.toolCallId,
        seq: item.seq,
        tool: tool.tool,
        command,
        status,
        exitCode,
        masked,
        ...(tool.outputPreview ? { outputPreview: tool.outputPreview } : {}),
      });
      continue;
    }

    // 5. request_review
    if (tool.tool === "request_review") {
      const parsed = parseReviewMarker(item.seq, tool.outputPreview);
      if (parsed) review = parsed;
      continue;
    }

    // 6. submit
    if (tool.tool === "submit") {
      submission = parseSubmitOutput(item.seq, tool);
    }
  }

  // Merge changed files from changesets as well.
  for (const changeset of session.changesets) {
    if (lastEditSeq === undefined || changeset.seq > lastEditSeq) {
      lastEditSeq = changeset.seq;
    }
    for (const file of changeset.files) {
      const prev = editSeqByFile.get(file.path) ?? 0;
      if (changeset.seq > prev) editSeqByFile.set(file.path, changeset.seq);
    }
  }

  const changedFiles = [...editSeqByFile.keys()].sort((a, b) => a.localeCompare(b));
  const staleFiles = changedFiles.filter((path) => {
    const editedAt = editSeqByFile.get(path) ?? 0;
    return lastGreenCheckSeq === undefined || editedAt > lastGreenCheckSeq;
  });

  // Hoàn thiện danh sách Spec rows kèm open/covered
  const openSet = new Set(reportedOpenIds ?? []);
  const specRows: AutonomousSpecRow[] = specOrder
    .map((id) => specMap.get(id))
    .filter((row): row is AutonomousSpecRow => row !== undefined)
    .map((row) => {
      if (reportedOpenIds !== undefined) {
        const isOpen = openSet.has(row.id);
        return {
          ...row,
          covered: !isOpen && row.status === "completed",
        };
      }
      return row;
    });

  const specTotalCount = Math.max(specRows.length, reportedSpecTotal ?? 0);
  const specCoveredCount =
    reportedSpecCovered !== undefined
      ? reportedSpecCovered
      : specRows.filter((row) => row.status === "completed").length;
  const specOpenIds =
    reportedOpenIds !== undefined
      ? reportedOpenIds
      : specRows
          .filter((row) => row.status === "pending" || row.status === "in_progress")
          .map((row) => row.id);

  // Suy pha Autonomous khớp workflow.rs::derive_phase
  let phase: AutonomousPhase = "orient";
  if (submission?.status === "accepted") {
    phase = "done";
  } else if (
    review !== undefined &&
    (lastEditSeq === undefined || review.seq > lastEditSeq)
  ) {
    phase = "review";
  } else if (lastEditSeq !== undefined) {
    phase =
      lastCheckSeq !== undefined && lastCheckSeq > lastEditSeq
        ? "verify"
        : "implement";
  } else if (lastSpecSeq !== undefined || specTotalCount > 0) {
    phase =
      lastCheckSeq !== undefined &&
      (lastSpecSeq === undefined || lastCheckSeq > lastSpecSeq)
        ? "reproduce"
        : "matrix";
  }

  const checklist = deriveChecklist(session, ordered);
  const recentChecks = checks.slice(-12).reverse();
  const passChecksCount = checks.filter((entry) => entry.status === "pass").length;
  const failChecksCount = checks.filter(
    (entry) => entry.status === "fail" || entry.status === "masked",
  ).length;

  const hasWorkflowActivity =
    mode === "autonomous" ||
    specTotalCount > 0 ||
    scratchpad !== undefined ||
    review !== undefined ||
    submission !== undefined;

  return {
    goal,
    phase,
    hasWorkflowActivity,
    specRows,
    specTotalCount,
    specCoveredCount,
    specOpenIds,
    specTruncated,
    checklist,
    ...(scratchpad ? { scratchpad } : {}),
    checks: recentChecks,
    passChecksCount,
    failChecksCount,
    ...(review ? { review } : {}),
    ...(submission ? { submission } : {}),
    changedFiles,
    staleFiles,
    ...(latestRoutingOf(session) ? { latestRouting: latestRoutingOf(session) } : {}),
    sessionTokens: aggregateTokens(session),
    subagents,
    hookCount: session.hookRuns.length,
    rewindCount: session.rewinds.length,
  };
}
