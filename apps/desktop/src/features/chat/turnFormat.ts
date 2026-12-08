import type {
  HealthState,
  ModelCatalogEntry,
  ModelRef,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type {
  ChatItemState,
  RoutingDecision,
  ToolCallState,
  TurnRecord,
} from "../../state/sessionStore";

/** "nvidia/minimaxai/minimax-m3.1-flash" → "minimax-m3.1-flash". */
export function shortModelName(modelId: string): string {
  const parts = modelId.split("/").filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? modelId;
}

export function modelFullName(ref: ModelRef): string {
  return vi.chat.callBadge(ref.provider_id, ref.model_id);
}

export interface TurnHeaderModel {
  label: string;
  title: string;
}

const CAUSE_LABELS: Record<
  RoutingDecision["cause"],
  (model: string) => string
> = {
  auto: vi.chat.turnHeader.auto,
  failover: vi.chat.turnHeader.failover,
  budget_downgrade: vi.chat.turnHeader.budget,
  escalation: vi.chat.turnHeader.escalation,
};

const ROUTING_SOURCE_LABELS = vi.chat.routing.source;
const ROUTING_TIER_LABELS = vi.chat.routing.tier;

export function routingTooltip(routing: RoutingDecision, fullName: string): string {
  const parts = [fullName];
  if (routing.source !== "none") {
    parts.push(ROUTING_SOURCE_LABELS[routing.source]);
  }
  if (routing.tier) parts.push(ROUTING_TIER_LABELS[routing.tier]);
  if (routing.task_type) parts.push(vi.chat.routing.taskType(routing.task_type));
  if (routing.confidence) parts.push(vi.chat.routing.confidence(routing.confidence));
  if (routing.classifier) {
    parts.push(vi.chat.routing.classifier(modelFullName(routing.classifier)));
  }
  parts.push(vi.chat.routing.latency(Number(routing.latency_ms)));
  if (routing.note) parts.push(vi.chat.routing.note(routing.note));
  return parts.join("\n");
}

/** One compact line per turn: chosen model plus the routing cause when present. */
export function turnHeaderModel(
  turn: Pick<TurnRecord, "routing" | "modelRef" | "calls">,
): TurnHeaderModel {
  const routing = turn.routing;
  const lastCall = turn.calls[turn.calls.length - 1];
  const ref =
    routing?.chosen ??
    turn.modelRef ??
    (lastCall === undefined
      ? undefined
      : { provider_id: lastCall.providerId, model_id: lastCall.modelId });
  if (!ref) return { label: vi.chat.noModel, title: "" };
  const full = modelFullName(ref);
  const short = shortModelName(ref.model_id);
  if (!routing) return { label: short, title: full };
  return {
    label: CAUSE_LABELS[routing.cause](short),
    title: routingTooltip(routing, full),
  };
}

export interface TurnUsage {
  input: number;
  output: number;
}

export function turnUsage(turn: Pick<TurnRecord, "calls">): TurnUsage | null {
  let input = 0;
  let output = 0;
  let found = false;
  for (const call of turn.calls) {
    if (!call.usage) continue;
    found = true;
    input += Number(call.usage.input_tokens);
    output += Number(call.usage.output_tokens);
  }
  return found ? { input, output } : null;
}

export function formatTokenCount(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}

export function turnDurationMs(
  turn: Pick<TurnRecord, "startedAt" | "finishedAt">,
  now = Date.now(),
): number | null {
  if (turn.startedAt === undefined) return null;
  const end = turn.finishedAt ?? now;
  return Math.max(0, end - turn.startedAt);
}

export function durationText(ms: number | null): string | null {
  if (ms === null) return null;
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return vi.chat.durationSeconds(seconds);
  const minutes = Math.floor(seconds / 60);
  return vi.chat.durationMinutes(minutes, seconds % 60);
}

export function turnStopReason(
  turn: Pick<TurnRecord, "state" | "stopReason" | "calls">,
): string | null {
  if (turn.state === undefined) return null;
  const reason =
    turn.stopReason ?? turn.calls[turn.calls.length - 1]?.stopReason ?? "";
  return reason.length > 0 ? vi.chat.stopReasonLabel(reason) : null;
}

/** Interrupted/shutdown/cancelled turns get a neutral warning, not a failure. */
export function isInterruptedTurn(
  turn: Pick<TurnRecord, "state" | "stopReason" | "calls">,
): boolean {
  if (turn.state === "interrupted" || turn.state === "cancelled") return true;
  const reason =
    turn.stopReason ?? turn.calls[turn.calls.length - 1]?.stopReason ?? "";
  return reason === "interrupted" || reason === "shutdown" || reason === "cancelled";
}

function parseArgs(preview: string | undefined): Record<string, unknown> | null {
  if (!preview) return null;
  try {
    const parsed: unknown = JSON.parse(preview);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return null;
    return parsed as Record<string, unknown>;
  } catch {
    return null;
  }
}

function firstString(
  args: Record<string, unknown> | null,
  keys: readonly string[],
): string | undefined {
  if (!args) return undefined;
  for (const key of keys) {
    const value = args[key];
    if (typeof value === "string" && value.trim().length > 0) return value.trim();
  }
  return undefined;
}

const TARGET_KEYS = [
  "command",
  "path",
  "file_path",
  "pattern",
  "query",
  "url",
  "selector",
  "task",
  "target",
] as const;

/** Verb + monospace target shown on one tool row. */
export function toolRowSummary(tool: ToolCallState): { verb: string; target: string } {
  const verb = tool.tool.trim().length > 0 ? tool.tool : "tool";
  const args = parseArgs(tool.argsPreview);
  const target = firstString(args, TARGET_KEYS) ?? tool.title.trim();
  return { verb, target };
}

/** Added/removed line counts for patch-like tools, when the payload has them. */
export function patchStats(
  tool: ToolCallState,
): { added: number; removed: number } | null {
  if (!/patch|edit|write|apply/i.test(`${tool.tool} ${tool.kind}`)) return null;
  const args = parseArgs(tool.argsPreview);
  const payloads = [
    tool.outputPreview,
    ...(args === null
      ? []
      : Object.values(args).filter((value): value is string => typeof value === "string")),
    tool.argsPreview,
  ];
  for (const text of payloads) {
    if (!text) continue;
    let added = 0;
    let removed = 0;
    for (const line of text.split(/\r?\n/)) {
      if (line.startsWith("+++") || line.startsWith("---")) continue;
      if (line.startsWith("+")) added += 1;
      else if (line.startsWith("-")) removed += 1;
    }
    if (added > 0 || removed > 0) return { added, removed };
  }
  return null;
}

export function parseExitCode(text: string | undefined): number | null {
  if (!text) return null;
  const match = /(?:exit(?:ed)?\s+(?:with\s+)?(?:code|status)|exit code|mã thoát)[:=\s]+(-?\d+)/i.exec(
    text,
  );
  if (!match) return null;
  const value = Number(match[1]);
  return Number.isFinite(value) ? value : null;
}

export interface OutputTail {
  text: string;
  hiddenLines: number;
}

/** Last `max` lines of tool output; the conversation never scrolls its own output. */
export function outputTail(text: string, max = 30): OutputTail {
  const lines = text.split(/\r?\n/);
  while (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
  const hiddenLines = Math.max(0, lines.length - max);
  return {
    text: lines.slice(hiddenLines).join("\n"),
    hiddenLines,
  };
}

const READ_TOOLS = new Set([
  "read_file",
  "read",
  "read_multiple_files",
  "list_dir",
  "list_files",
  "list_directory",
  "grep",
  "glob",
  "search_files",
  "code_search",
  "find_files",
]);

export function isReadTool(tool: ToolCallState): boolean {
  if (tool.kind === "read" && !/edit|write|patch|apply/i.test(tool.tool)) return true;
  return READ_TOOLS.has(tool.tool);
}

export type TurnEntry =
  | { kind: "single"; itemId: string }
  | { kind: "readGroup"; itemIds: string[] };

/** Consecutive read/list/grep calls fold into one expandable "Đã đọc N tệp" row. */
export function groupReadCalls(
  entries: readonly { itemId: string; item?: ChatItemState }[],
): TurnEntry[] {
  const out: TurnEntry[] = [];
  let pending: string[] = [];
  const flush = (): void => {
    if (pending.length === 0) return;
    out.push(
      pending.length >= 2
        ? { kind: "readGroup", itemIds: pending }
        : { kind: "single", itemId: pending[0] as string },
    );
    pending = [];
  };
  for (const entry of entries) {
    const tool = entry.item?.kind === "tool" ? entry.item.tool : undefined;
    if (tool && isReadTool(tool)) {
      pending.push(entry.itemId);
      continue;
    }
    flush();
    out.push({ kind: "single", itemId: entry.itemId });
  }
  flush();
  return out;
}

export function shouldCollapsePrompt(text: string, maxLines = 8): boolean {
  return text.split(/\r?\n/).length > maxLines;
}

export function shouldFollow(
  scrollHeight: number,
  scrollTop: number,
  clientHeight: number,
  threshold = 48,
): boolean {
  return scrollHeight - scrollTop - clientHeight <= threshold;
}

export const AUTO_MODEL: ModelRef = { provider_id: "auto", model_id: "auto" };

export interface ModelPickerEntry {
  value: string;
  ref: ModelRef;
  label: string;
  auto: boolean;
  free: boolean;
  local: boolean;
  health: HealthState;
}

export interface ModelPickerGroup {
  key: string;
  providerId: string;
  auto: boolean;
  entries: ModelPickerEntry[];
}

export function modelOptionValue(ref: ModelRef): string {
  return `${ref.provider_id}|${ref.model_id}`;
}

export function autoModelOptionValue(): string {
  return modelOptionValue(AUTO_MODEL);
}

export function parseModelOptionValue(value: string): ModelRef | null {
  const separator = value.indexOf("|");
  if (separator <= 0) return null;
  const providerId = value.slice(0, separator);
  const modelId = value.slice(separator + 1);
  if (providerId.length === 0 || modelId.length === 0) return null;
  return { provider_id: providerId, model_id: modelId };
}

export function healthLabel(state: HealthState): string {
  return vi.chat.health[state];
}

/** "Tự động" first, then full model names grouped by provider. */
export function modelPickerGroups(models: readonly ModelCatalogEntry[]): ModelPickerGroup[] {
  const auto: ModelPickerGroup = {
    key: "auto",
    providerId: "",
    auto: true,
    entries: [
      {
        value: modelOptionValue(AUTO_MODEL),
        ref: AUTO_MODEL,
        label: vi.chat.modelAuto,
        auto: true,
        free: false,
        local: false,
        health: "unknown",
      },
    ],
  };
  const groups: ModelPickerGroup[] = [auto];
  const byProvider = new Map<string, ModelPickerGroup>();
  for (const model of models) {
    let group = byProvider.get(model.provider_id);
    if (!group) {
      group = { key: `provider:${model.provider_id}`, providerId: model.provider_id, auto: false, entries: [] };
      byProvider.set(model.provider_id, group);
      groups.push(group);
    }
    group.entries.push({
      value: modelOptionValue({
        provider_id: model.provider_id,
        model_id: model.model_id,
      }),
      ref: { provider_id: model.provider_id, model_id: model.model_id },
      label: model.display_name,
      auto: false,
      free: model.free === true,
      local: model.local === true,
      health: model.health?.state ?? "unknown",
    });
  }
  return groups;
}

export function modelTags(entry: ModelPickerEntry): string[] {
  const tags: string[] = [];
  if (entry.free) tags.push(vi.chat.modelFree);
  if (entry.local) tags.push(vi.chat.modelLocal);
  return tags;
}

export function modelOptionLabel(entry: ModelPickerEntry): string {
  if (entry.auto) return entry.label;
  const tags = modelTags(entry);
  const suffix = tags.length > 0 ? ` (${tags.join(", ")})` : "";
  return `${entry.label}${suffix}`;
}
