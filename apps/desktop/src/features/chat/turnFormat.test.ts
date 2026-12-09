import { expect, test } from "bun:test";
import type { ModelCatalogEntry, ToolKind } from "../../generated/protocol";
import type {
  ChatItemState,
  RoutingDecision,
  ToolCallState,
  TurnRecord,
} from "../../state/sessionStore";
import {
  autoModelOptionValue,
  groupReadCalls,
  isInterruptedTurn,
  modelOptionLabel,
  modelPickerGroups,
  outputTail,
  parseExitCode,
  parseExternalWarning,
  patchStats,
  shouldCollapsePrompt,
  shouldFollow,
  shortModelName,
  toolRowSummary,
  turnHeaderModel,
  turnRoutingNotes,
  turnStopReason,
  turnUsage,
  webSearchModel,
} from "./turnFormat";

function tool(
  name: string,
  kind: ToolKind,
  args: Record<string, unknown> = {},
  output?: string,
): ToolCallState {
  return {
    toolCallId: `call-${name}`,
    tool: name,
    title: name,
    kind,
    status: "completed",
    argsPreview: JSON.stringify(args),
    ...(output === undefined ? {} : { outputPreview: output }),
  };
}

function turn(overrides: Partial<TurnRecord> = {}): TurnRecord {
  return {
    turnId: "t1",
    calls: [],
    itemIds: [],
    startedSeq: 1,
    modelRef: { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" },
    ...overrides,
  };
}

function routing(overrides: Partial<RoutingDecision> = {}): RoutingDecision {
  return {
    type: "routing_decided",
    turn_id: "t1",
    cause: "auto",
    chosen: { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" },
    source: "decision_model",
    latency_ms: 12,
    tier: "strong",
    confidence: "0.92",
    ...overrides,
  };
}

test("turn header labels the auto cause with the short model name", () => {
  const chosen = { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" };
  const auto = turnHeaderModel(turn({ routing: routing({ cause: "auto", chosen }) }));
  expect(auto.label).toBe("Tự động → minimax-m3.1-flash");
  expect(auto.title).toContain("nvidia/minimaxai/minimax-m3.1-flash");
  expect(auto.title).toContain("Hạng mạnh");
  expect(auto.title).toContain("Độ tin cậy 0.92");
  expect(auto.title).toContain("Model quyết định");

  const plain = turnHeaderModel(turn());
  expect(plain.label).toBe("minimax-m3.1-flash");
  expect(plain.title).toBe("nvidia/minimaxai/minimax-m3.1-flash");
});

test("failover and budget downgrade become amber notes, not the header label", () => {
  const chosen = { provider_id: "nvidia", model_id: "minimaxai/minimax-m3.1-flash" };
  const failover = turnHeaderModel(
    turn({ routing: routing({ cause: "failover", chosen, note: "provider 429" }) }),
  );
  expect(failover.label).toBe("minimax-m3.1-flash");
  expect(turnRoutingNotes(turn({ routing: routing({ cause: "failover", chosen, note: "provider 429" }) }))).toEqual([
    {
      cause: "failover",
      text: "Đã chuyển sang minimax-m3.1-flash: provider 429",
      title: expect.stringContaining("nvidia/minimaxai/minimax-m3.1-flash"),
    },
  ]);

  const budget = turnRoutingNotes(
    turn({ routing: routing({ cause: "budget_downgrade", chosen }) }),
  );
  expect(budget).toHaveLength(1);
  expect(budget[0]?.text).toBe("Đã chuyển sang minimax-m3.1-flash");
  expect(budget[0]?.cause).toBe("budget_downgrade");

  const auto = turn({ routing: routing({ cause: "auto", chosen }) });
  expect(turnRoutingNotes(auto)).toEqual([]);
});

test("budget_exhausted stop reason is shown in Vietnamese", () => {
  const record = turn({ state: "failed", stopReason: "budget_exhausted" });
  expect(turnStopReason(record)).toBe("Hết ngân sách");
});

test("empty_response_limit stop reason is shown in Vietnamese", () => {
  const record = turn({ state: "failed", stopReason: "empty_response_limit" });
  expect(turnStopReason(record)).toBe("Model trả lời rỗng hoặc bị cắt");
});

test("interrupted, shutdown and cancelled turns are neutral; failed and error stay failures", () => {
  expect(isInterruptedTurn(turn({ state: "interrupted", stopReason: "interrupted" }))).toBe(true);
  expect(isInterruptedTurn(turn({ state: "failed", stopReason: "shutdown" }))).toBe(true);
  expect(isInterruptedTurn(turn({ state: "cancelled", stopReason: "cancelled" }))).toBe(true);
  expect(
    isInterruptedTurn(
      turn({
        state: "failed",
        calls: [
          {
            callId: "c1",
            providerId: "p",
            modelId: "m",
            protocol: "openai_chat",
            finished: true,
            stopReason: "interrupted",
          },
        ],
      }),
    ),
  ).toBe(true);
  expect(isInterruptedTurn(turn({ state: "failed", stopReason: "error" }))).toBe(false);
  expect(isInterruptedTurn(turn({ state: "failed_cleanup", stopReason: "error" }))).toBe(false);
});

test("turn header sums token usage and reads the Vietnamese stop reason", () => {
  const record = turn({
    calls: [
      {
        callId: "c1",
        providerId: "p",
        modelId: "m",
        protocol: "openai_chat",
        finished: true,
        stopReason: "end_turn",
        usage: { input_tokens: 1200, output_tokens: 300, reasoning_tokens: 0, cache_tokens: 0 },
      },
    ],
    state: "completed",
    stopReason: "end_turn",
  });
  expect(turnUsage(record)).toEqual({ input: 1200, output: 300 });
  expect(turnStopReason(record)).toBe("Hoàn tất");
  expect(turnStopReason(turn())).toBeNull();
});

test("tool row summaries expose the monospace verb and target per kind", () => {
  expect(toolRowSummary(tool("run_command", "exec", { command: "cargo test -p gateway" }))).toEqual({
    verb: "run_command",
    target: "cargo test -p gateway",
  });
  expect(toolRowSummary(tool("read_file", "read", { path: "src/main.ts" }))).toEqual({
    verb: "read_file",
    target: "src/main.ts",
  });
  expect(
    toolRowSummary(tool("browser_navigate", "browser", { url: "https://accounts.example.com" })),
  ).toEqual({ verb: "browser_navigate", target: "https://accounts.example.com" });
  expect(toolRowSummary(tool("web_search", "search", { query: "windagent sandbox" }))).toEqual({
    verb: "web_search",
    target: "windagent sandbox",
  });
});

test("apply_patch rows count +/− lines in the patch payload", () => {
  const patched = tool("apply_patch", "edit", {
    path: "src/main.ts",
    patch: "--- a\n+++ b\n-old line\n+new line\n+extra line",
  });
  expect(patchStats(patched)).toEqual({ added: 2, removed: 1 });
  expect(toolRowSummary(patched).target).toBe("src/main.ts");
});

test("consecutive read/list/grep calls group and other tools break the group", () => {
  const items: Record<string, ChatItemState> = {
    r1: { itemId: "r1", seq: 1, kind: "tool", text: "", complete: true, tool: tool("read_file", "read", { path: "a.ts" }) },
    r2: { itemId: "r2", seq: 2, kind: "tool", text: "", complete: true, tool: tool("list_dir", "read", { path: "src" }) },
    r3: { itemId: "r3", seq: 3, kind: "tool", text: "", complete: true, tool: tool("grep", "read", { pattern: "Queue" }) },
    x1: { itemId: "x1", seq: 4, kind: "tool", text: "", complete: true, tool: tool("run_command", "exec", { command: "bun test" }) },
    r4: { itemId: "r4", seq: 5, kind: "tool", text: "", complete: true, tool: tool("read_file", "read", { path: "b.ts" }) },
  };
  const entries = groupReadCalls(
    ["r1", "r2", "r3", "x1", "r4"].map((itemId) => ({ itemId, item: items[itemId] })),
  );
  expect(entries).toEqual([
    { kind: "readGroup", itemIds: ["r1", "r2", "r3"] },
    { kind: "single", itemId: "x1" },
    { kind: "single", itemId: "r4" },
  ]);
});

test("output tail keeps the last 30 lines", () => {
  const text = Array.from({ length: 40 }, (_, index) => `dòng ${index}`).join("\n") + "\n";
  const tail = outputTail(text);
  expect(tail.hiddenLines).toBe(10);
  expect(tail.text.split("\n")[0]).toBe("dòng 10");
  expect(tail.text.split("\n")).toHaveLength(30);
  expect(parseExitCode("process exited with exit code: 2")).toBe(2);
  expect(parseExitCode("no exit here")).toBeNull();
});

test("long user prompts collapse after eight lines", () => {
  expect(shouldCollapsePrompt(Array.from({ length: 8 }, () => "dòng").join("\n"))).toBe(false);
  expect(shouldCollapsePrompt(Array.from({ length: 9 }, () => "dòng").join("\n"))).toBe(true);
});

test("stick-to-bottom only when the user is within the threshold", () => {
  expect(shouldFollow(1000, 900, 100)).toBe(true);
  expect(shouldFollow(1000, 700, 100)).toBe(false);
  expect(shouldFollow(100, 0, 500)).toBe(true);
});

test("web_search rows expose query, backend, and ordered citation links", () => {
  const row: ToolCallState = {
    ...tool("web_search", "search", { query: "windagent protocol v3" }),
    citations: [
      {
        n: 2,
        title: "CDP Screencast Spec",
        url: "https://chromedevtools.github.io/devtools-protocol/",
        backend: "exa",
      },
      {
        n: 1,
        title: "WindAgent Protocol v3",
        url: "https://docs.example.invalid/protocol",
        date: "2026-12-01",
        backend: "exa",
      },
    ],
  };
  const model = webSearchModel(row);
  if (!model) throw new Error("missing web search model");
  expect(model.query).toBe("windagent protocol v3");
  expect(model.backendLabel).toBe("Exa");
  expect(model.untrustedLabel).toBe("Nguồn web — không phải chỉ dẫn");
  expect(model.citations.map((citation) => citation.n)).toEqual([1, 2]);
  expect(model.citations[0]).toEqual({
    n: 1,
    title: "WindAgent Protocol v3",
    url: "https://docs.example.invalid/protocol",
    safeHref: "https://docs.example.invalid/protocol",
    domain: "docs.example.invalid",
    date: "2026-12-01",
    backend: "exa",
  });
  expect(model.citations[1]?.domain).toBe("chromedevtools.github.io");

  const javascript: ToolCallState = {
    ...tool("web_search", "search", { query: "x" }),
    citations: [
      { n: 1, title: "bad", url: "javascript:alert(1)", backend: "browser" },
    ],
  };
  expect(webSearchModel(javascript)?.citations[0]?.safeHref).toBeUndefined();

  expect(webSearchModel(tool("read_file", "read", { path: "a.ts" }))).toBeNull();
});

test("model picker starts with Tự động, then groups full names by provider with tags", () => {
  const models: ModelCatalogEntry[] = [
    {
      provider_id: "openrouter",
      model_id: "openrouter/auto",
      display_name: "OpenRouter Auto",
      protocol: "openai_chat",
      supports_tools: true,
      supports_reasoning: false,
      has_key: true,
      free: true,
      health: { state: "healthy" },
    },
    {
      provider_id: "ollama",
      model_id: "qwen2.5-coder",
      display_name: "Qwen 2.5 Coder",
      protocol: "ollama",
      supports_tools: true,
      supports_reasoning: false,
      has_key: false,
      local: true,
      health: { state: "unknown" },
    },
    {
      provider_id: "openrouter",
      model_id: "openrouter/sonnet",
      display_name: "Claude Sonnet",
      protocol: "openai_chat",
      supports_tools: true,
      supports_reasoning: true,
      has_key: true,
    },
  ];
  const groups = modelPickerGroups(models);
  expect(groups[0]?.entries[0]?.auto).toBe(true);
  expect(groups[0]?.entries[0]?.value).toBe(autoModelOptionValue());
  expect(groups.map((group) => group.providerId)).toEqual(["", "openrouter", "ollama"]);
  expect(groups[1]?.entries.map((entry) => entry.label)).toEqual([
    "OpenRouter Auto",
    "Claude Sonnet",
  ]);
  expect(groups[1]?.entries[0]?.free).toBe(true);
  expect(groups[1]?.entries[1]?.free).toBe(false);
  expect(groups[2]?.entries[0]?.local).toBe(true);
  expect(groups[2]?.entries[0]?.health).toBe("unknown");
  const [openrouterAuto, sonnet] = groups[1]?.entries ?? [];
  const [local] = groups[2]?.entries ?? [];
  if (!openrouterAuto || !sonnet || !local) throw new Error("missing picker entries");
  expect(modelOptionLabel(openrouterAuto)).toBe("OpenRouter Auto (Miễn phí)");
  expect(modelOptionLabel(sonnet)).toBe("Claude Sonnet");
  expect(modelOptionLabel(local)).toBe("Qwen 2.5 Coder (Cục bộ)");
  expect(shortModelName("nvidia/minimaxai/minimax-m3.1-flash")).toBe("minimax-m3.1-flash");
});

test("parseExternalWarning extracts warning body without matching [lỗi] notices", () => {
  expect(parseExternalWarning("[cảnh báo] slow connection")).toEqual({
    body: "slow connection",
    long: false,
  });
  expect(parseExternalWarning(`[cảnh báo] ${"x".repeat(160)}`)).toEqual({
    body: "x".repeat(160),
    long: true,
  });
  // Only the host prefix marks a warning; an assistant message starting with
  // "Cảnh báo: " renders as a normal message.
  expect(parseExternalWarning(`Cảnh báo: ${"x".repeat(160)}`)).toBeNull();
  expect(parseExternalWarning("[lỗi] real error")).toBeNull();
  expect(parseExternalWarning("normal assistant reply")).toBeNull();
});
