import { describe, expect, test } from "bun:test";
import type { SessionRecord } from "../../state/sessionStore";
import {
  autonomousThresholds,
  deriveSessionTelemetry,
  isMaskedCommand,
} from "./autonomousState";

function baseSession(): SessionRecord {
  return {
    sessionId: "s-auto",
    loaded: true,
    loading: false,
    resyncing: false,
    nextSeq: 100,
    pending: {},
    turns: [
      {
        turnId: "t1",
        calls: [
          {
            callId: "c1",
            providerId: "nvidia",
            modelId: "minimaxai/minimax-m3.1-flash",
            protocol: "openai_chat",
            finished: true,
            usage: {
              input_tokens: 12_000,
              output_tokens: 1_500,
              reasoning_tokens: 400,
              cache_tokens: 3_000,
            },
          },
        ],
        itemIds: ["u1", "tool-spec", "tool-todo", "tool-pad", "tool-edit", "tool-probe", "tool-rev"],
        startedSeq: 1,
      },
    ],
    items: {
      u1: {
        itemId: "u1",
        seq: 1,
        kind: "user",
        text: "",
        complete: true,
        content: [
          { type: "text", text: "Sửa lỗi parser XML và thêm kiểm thử đơn vị." },
          { type: "file", path: "src/parser.rs" },
        ],
      },
      "tool-spec": {
        itemId: "tool-spec",
        seq: 2,
        kind: "tool",
        text: "",
        complete: true,
        tool: {
          toolCallId: "tc-spec",
          tool: "spec_write",
          title: "spec_write",
          kind: "other",
          status: "completed",
          argsPreview: JSON.stringify({
            rows: [
              {
                id: "S1",
                spec_ref: "Xử lý thuộc tính rỗng",
                expected: "Trả chuỗi rỗng thay vì None",
                probe: "cargo test parser_empty_attr",
                kind: "falsy",
              },
            ],
          }),
          outputPreview:
            "Spec updated: 2 rows. Applied S1, S2.\nWorkflow: 1/2 covered; open S2",
        },
      },
      "tool-todo": {
        itemId: "tool-todo",
        seq: 3,
        kind: "tool",
        text: "",
        complete: true,
        tool: {
          toolCallId: "tc-todo",
          tool: "todo_write",
          title: "todo_write",
          kind: "other",
          status: "completed",
          argsPreview: JSON.stringify({
            items: [
              { id: "T1", text: "Đọc parser hiện tại", status: "completed", covers: ["S1"] },
              { id: "T2", text: "Sửa nhánh thuộc tính rỗng", status: "in_progress", covers: ["S1", "S2"] },
            ],
          }),
        },
      },
      "tool-pad": {
        itemId: "tool-pad",
        seq: 4,
        kind: "tool",
        text: "",
        complete: true,
        tool: {
          toolCallId: "tc-pad",
          tool: "scratchpad_write",
          title: "scratchpad_write",
          kind: "other",
          status: "completed",
          argsPreview: '{"text":"Giả thuyết: nhánh None bỏ qua chuỗi rỗng ở dòng 42',
        },
      },
      "tool-edit": {
        itemId: "tool-edit",
        seq: 5,
        kind: "tool",
        text: "",
        complete: true,
        tool: {
          toolCallId: "tc-edit",
          tool: "edit",
          title: "edit: src/parser.rs",
          kind: "write",
          status: "completed",
          argsPreview: '{"path":"src/parser.rs"}',
        },
      },
      "tool-probe": {
        itemId: "tool-probe",
        seq: 6,
        kind: "tool",
        text: "",
        complete: true,
        tool: {
          toolCallId: "tc-probe",
          tool: "run_probe",
          title: "run_probe: cargo test parser_empty_attr",
          kind: "execute",
          status: "completed",
          argsPreview: '{"command":"cargo test parser_empty_attr"}',
          outputPreview: "exit code: 0; 0.2s\nok",
        },
      },
      "tool-rev": {
        itemId: "tool-rev",
        seq: 7,
        kind: "tool",
        text: "",
        complete: true,
        tool: {
          toolCallId: "tc-rev",
          tool: "request_review",
          title: "request_review",
          kind: "agent",
          status: "completed",
          outputPreview:
            "REVIEW rev=1 verdict=ready findings=0 dropped=1 pre_existing=0 timeout=false raw=.windagent/review/rev-1.md",
        },
      },
    },
    todo: [
      { text: "Đọc parser hiện tại", done: true },
      { text: "Sửa nhánh thuộc tính rỗng", done: false },
    ],
    compacting: null,
    permissions: {},
    changesets: [],
    browserSteps: [],
    mode: { seq: 1, value: "autonomous" },
    plans: [],
    executedPlans: new Set(),
    checkpointSeq: 0,
    rewinds: [],
    hookRuns: [],
    memorySeq: 0,
    loadingPlanHistory: false,
    planHistoryError: false,
    hasMoreBefore: false,
    loadingMore: false,
  };
}

describe("autonomousState", () => {
  test("extracts goal, phase, spec rows, checklist, truncated scratchpad, checks, review, and tokens", () => {
    const telemetry = deriveSessionTelemetry(baseSession(), "autonomous");
    expect(telemetry.goal?.text).toBe("Sửa lỗi parser XML và thêm kiểm thử đơn vị.");
    expect(telemetry.goal?.attachments).toEqual(["src/parser.rs"]);
    expect(telemetry.phase).toBe("review");

    expect(telemetry.specTotalCount).toBe(2);
    expect(telemetry.specCoveredCount).toBe(1);
    expect(telemetry.specOpenIds).toEqual(["S2"]);
    expect(telemetry.specRows.map((row) => row.id)).toEqual(["S1", "S2"]);
    expect(telemetry.specRows[0]?.kind).toBe("falsy");

    expect(telemetry.checklist).toHaveLength(2);
    expect(telemetry.checklist[0]).toMatchObject({ id: "T1", status: "completed", covers: ["S1"] });
    expect(telemetry.checklist[1]).toMatchObject({
      id: "T2",
      status: "in_progress",
      covers: ["S1", "S2"],
    });

    expect(telemetry.scratchpad?.text).toContain("Giả thuyết: nhánh None");
    expect(telemetry.scratchpad?.truncated).toBe(true);

    expect(telemetry.checks).toHaveLength(1);
    expect(telemetry.checks[0]?.status).toBe("pass");
    expect(telemetry.checks[0]?.exitCode).toBe(0);
    expect(telemetry.changedFiles).toEqual(["src/parser.rs"]);
    expect(telemetry.staleFiles).toEqual([]);

    expect(telemetry.review).toMatchObject({
      rev: 1,
      verdict: "ready",
      findingsCount: 0,
      dropped: 1,
      rawPath: ".windagent/review/rev-1.md",
    });

    expect(telemetry.sessionTokens).toEqual({
      input: 12_000,
      output: 1_500,
      reasoning: 400,
      cache: 3_000,
      calls: 1,
    });
  });

  test("marks masked commands and stale files edited after last green check", () => {
    const session = baseSession();
    delete session.items["tool-rev"];
    session.items["tool-edit-2"] = {
      itemId: "tool-edit-2",
      seq: 8,
      kind: "tool",
      text: "",
      complete: true,
      tool: {
        toolCallId: "tc-edit-2",
        tool: "write_file",
        title: "write_file: src/extra.rs",
        kind: "write",
        status: "completed",
        argsPreview: '{"path":"src/extra.rs"}',
      },
    };
    session.items["tool-masked"] = {
      itemId: "tool-masked",
      seq: 9,
      kind: "tool",
      text: "",
      complete: true,
      tool: {
        toolCallId: "tc-masked",
        tool: "run_command",
        title: "run_command: cargo test | tail -20",
        kind: "execute",
        status: "completed",
        argsPreview: '{"command":"cargo test | tail -20"}',
        outputPreview: "exit code: 0",
      },
    };
    const telemetry = deriveSessionTelemetry(session, "autonomous");
    expect(telemetry.phase).toBe("verify");
    expect(telemetry.checks[0]?.status).toBe("masked");
    expect(telemetry.staleFiles).toEqual(["src/extra.rs"]);
    expect(isMaskedCommand("cargo test | tail -20")).toBe(true);
    expect(isMaskedCommand("cargo test")).toBe(false);
  });

  test("scales autonomous thresholds for small and large windows", () => {
    expect(autonomousThresholds(262_144)).toEqual({
      prepare: 90_000,
      compact: 130_000,
      hard: 150_000,
    });
    expect(autonomousThresholds(128_000)).toEqual({
      prepare: 67_200,
      compact: 95_200,
      hard: 112_000,
    });
  });
});
