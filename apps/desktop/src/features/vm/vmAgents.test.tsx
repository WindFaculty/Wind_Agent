import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { ActivityBarView } from "../../app/ActivityBar";
import type { VmSessionSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import type { ChatItemState, PendingPermission, SessionRecord, TurnRecord } from "../../state/sessionStore";
import { defaultWorkspaceLayout, useUiStore } from "../../state/uiStore";
import { VmAgentCard } from "./VmAgentsView";
import { agentDot, describeAgentActivity, orderVmAgents, plainExcerpt, vmCreateOptions } from "./vmAgents";
import { defaultVmSessionChoice } from "./VmSessionFields";
import { vmText } from "./vmText";

function record(partial: Partial<SessionRecord> = {}): SessionRecord {
  return {
    sessionId: "s1",
    loaded: true,
    loading: false,
    resyncing: false,
    nextSeq: 1,
    pending: {},
    turns: [],
    items: {},
    todo: [],
    compacting: null,
    permissions: {},
    changesets: [],
    browserSteps: [],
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
    ...partial,
  };
}

function turn(turnId: string, itemIds: string[], state?: TurnRecord["state"], error?: string): TurnRecord {
  return {
    turnId, itemIds, calls: [], startedSeq: 1,
    ...(state ? { state } : {}), ...(error ? { error } : {}),
  };
}

function item(itemId: string, partial: Partial<ChatItemState>): ChatItemState {
  return { itemId, seq: 1, kind: "assistant", text: "", complete: true, ...partial };
}

function summary(sessionId: string, title?: string): VmSessionSummary {
  return {
    session_id: sessionId,
    ...(title ? { title } : {}),
    updated_ms: 1_800_000_000_000,
    status: { session_id: sessionId, state: "running", preset: "default", root: false,
      cpu_percent_x100: 1234, ram_bytes: 2 * 1024 * 1024 * 1024 },
  };
}

describe("describeAgentActivity", () => {
  it("chưa có bản ghi thì báo đang tải, có bản ghi rỗng thì chưa nhận nhiệm vụ", () => {
    expect(describeAgentActivity(undefined).kind).toBe("unknown");
    expect(describeAgentActivity(record()).kind).toBe("idle");
  });

  it("lượt đang chạy hiện công cụ đang chạy kèm tên công cụ", () => {
    const activity = describeAgentActivity(record({
      currentTurnId: "t1",
      turns: [turn("t1", ["u", "a"])],
      items: {
        u: item("u", { kind: "user", text: "Sửa test" }),
        a: item("a", { kind: "tool", tool: {
          toolCallId: "c1", tool: "run_command", title: "cargo test -p vm", kind: "exec", status: "running",
        } }),
      },
      todo: [{ text: "a", done: true }, { text: "b", done: false }],
    }));
    expect(activity).toEqual({
      kind: "tool", label: vmText.agentTool, detail: "cargo test -p vm", todo: { done: 1, total: 2 },
    });
  });

  it("công cụ đang chạy kèm hai dòng output trực tiếp cuối cùng", () => {
    const activity = describeAgentActivity(record({
      currentTurnId: "t1",
      turns: [turn("t1", ["a"])],
      items: {
        a: item("a", { kind: "tool", tool: {
          toolCallId: "c1", tool: "run_command", title: "cargo test -p vm", kind: "exec",
          status: "running", outputPreview: "dòng 1\n\ndòng 2\ndòng 3\n",
        } }),
      },
    }));
    expect(activity).toEqual({
      kind: "tool",
      label: vmText.agentTool,
      detail: "cargo test -p vm",
      output: "dòng 2\ndòng 3",
    });
  });

  it("lượt đang chạy mà chưa có bước công cụ thì đang suy nghĩ hoặc đang viết", () => {
    expect(describeAgentActivity(record({ currentTurnId: "t1", turns: [turn("t1", [])] })).kind)
      .toBe("thinking");
    const writing = describeAgentActivity(record({
      currentTurnId: "t1",
      turns: [turn("t1", ["a"])],
      items: { a: item("a", { text: "Đang sửa tệp lib.rs", complete: false }) },
    }));
    expect(writing.kind).toBe("writing");
    expect(writing.detail).toBe("Đang sửa tệp lib.rs");
  });

  it("quyền đang chờ được ưu tiên hơn bước đang chạy", () => {
    const permission = { request: { summary: "Chạy lệnh rm trong máy ảo" } } as unknown as PendingPermission;
    const activity = describeAgentActivity(record({
      currentTurnId: "t1",
      turns: [turn("t1", [])],
      permissions: { p1: permission },
    }));
    expect(activity.kind).toBe("waiting");
    expect(activity.detail).toBe("Chạy lệnh rm trong máy ảo");
    expect(agentDot(activity)).toBe("waiting");
  });

  it("lượt đã kết thúc hiện câu trả lời cuối, lỗi hoặc trạng thái dừng", () => {
    const done = describeAgentActivity(record({
      turns: [turn("t1", ["a"], "completed")],
      items: { a: item("a", { text: "Đã sửa xong 3 test." }) },
    }));
    expect(done).toEqual({ kind: "done", label: vmText.agentDone, detail: "Đã sửa xong 3 test." });
    expect(describeAgentActivity(record({ turns: [turn("t1", [], "failed", "hết ngân sách")] })))
      .toEqual({ kind: "failed", label: vmText.agentFailed, detail: "hết ngân sách" });
    expect(describeAgentActivity(record({ turns: [turn("t1", [], "interrupted")] })).kind)
      .toBe("interrupted");
  });
});

describe("plainExcerpt", () => {
  it("bỏ tiêu đề, gạch đầu dòng, nhấn mạnh, mã và khối mã của markdown", () => {
    expect(plainExcerpt("## Phân tích nhanh\n- Có `src/main.ts` và **lib.rs**\n```ts\nlet x = 1;\n```\nXong [log](a.txt)."))
      .toBe("Phân tích nhanh Có src/main.ts và lib.rs Xong log.");
    expect(plainExcerpt("Gọi run_command rồi read_file")).toBe("Gọi run_command rồi read_file");
  });
});

describe("orderVmAgents", () => {
  it("đưa agent đang bận lên đầu, giữ thứ tự host cho phần còn lại", () => {
    const sessions = [summary("a"), summary("b"), summary("c")];
    const records = {
      c: record({ sessionId: "c", currentTurnId: "t", turns: [turn("t", [])] }),
      a: record({ sessionId: "a", turns: [turn("t", [], "completed")] }),
    };
    expect(orderVmAgents(sessions, records).map((s) => s.session_id)).toEqual(["c", "a", "b"]);
  });
});

describe("vmCreateOptions", () => {
  it("chuyển lựa chọn form thành tùy chọn session/new (root bật mặc định)", () => {
    expect(vmCreateOptions({ ...defaultVmSessionChoice, processors: 4, preset: "offline" })).toEqual({
      preset: "offline", root_workload: true, processors: 4, ram_mib: 4096, scratch_gib: 8,
    });
    expect(
      vmCreateOptions({ ...defaultVmSessionChoice, ramMaxMib: 16384 }),
    ).toMatchObject({ ram_max_mib: 16384 });
  });
});

describe("khung Máy ảo", () => {
  it("thanh hoạt động có nút Máy ảo khi đã mở workspace", () => {
    const markup = renderToStaticMarkup(
      <ActivityBarView activity="vm" sideVisible hasWorkspace reviewCount={0} pendingCount={0} onSelect={() => {}} />,
    );
    expect(markup).toContain('data-testid="activity-vm"');
    expect(markup).toContain(`aria-label="${vi.shell.activity.vm}"`);
    expect(markup).toMatch(/data-testid="activity-vm"[^>]*aria-pressed="true"/);
  });

  it("thẻ agent hiện tên, trạng thái máy ảo, việc đang làm, tài nguyên và nút dừng", () => {
    const markup = renderToStaticMarkup(
      <VmAgentCard workspaceId="ws" session={summary("s1", "Agent sửa CI")} now={1_800_000_030_000}
        record={record({
          currentTurnId: "t1",
          turns: [turn("t1", ["a"])],
          items: { a: item("a", { kind: "tool", tool: {
            toolCallId: "c1", tool: "run_command", title: "bun run test", kind: "exec", status: "running",
          } }) },
        })} />,
    );
    expect(markup).toContain("Agent sửa CI");
    expect(markup).toContain(vmText.running);
    expect(markup).toContain(vmText.agentTool);
    expect(markup).toContain("bun run test");
    expect(markup).toContain("CPU 12.3%");
    expect(markup).toContain("RAM 2.0 GiB");
    expect(markup).toContain('data-testid="vm-agent-stop"');
  });

  it("thẻ agent hiện hai dòng output cuối của công cụ đang chạy", () => {
    const markup = renderToStaticMarkup(
      <VmAgentCard workspaceId="ws" session={summary("s1")}
        record={record({
          currentTurnId: "t1",
          turns: [turn("t1", ["a"])],
          items: { a: item("a", { kind: "tool", tool: {
            toolCallId: "c1", tool: "run_command", title: "bun run test", kind: "exec",
            status: "running", outputPreview: "dòng 0\ndòng 1\ndòng 2\n",
          } }) },
        })} />,
    );
    expect(markup).toContain('data-testid="vm-agent-output"');
    expect(markup).toContain("dòng 1");
    expect(markup).toContain("dòng 2");
    expect(markup).not.toContain("dòng 0");
  });

  it("thẻ agent rảnh không có nút dừng lượt", () => {
    const markup = renderToStaticMarkup(
      <VmAgentCard workspaceId="ws" session={summary("s1")} record={record()} />,
    );
    expect(markup).toContain(vmText.agentIdle);
    expect(markup).not.toContain('data-testid="vm-agent-stop"');
  });

  it("hoạt động vm được giữ qua serialize/hydrate bố cục", () => {
    useUiStore.setState({ ...defaultWorkspaceLayout(), activeWorkspaceId: "ws-1", layouts: {}, hydrated: true });
    useUiStore.getState().setActivity("vm");
    const json = useUiStore.getState().serialize();
    useUiStore.getState().setActivity("explorer");
    useUiStore.getState().hydrate(json);
    expect(useUiStore.getState().activity).toBe("vm");
  });
});

describe("vm/list (host giả lập)", () => {
  it("chỉ liệt kê phiên tạo với execution vm của đúng workspace", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const vmSession = await host.call("session/new", {
      workspace_id: workspace.workspace_id, model_ref: model, title: "Agent VM", execution: "vm",
      vm: { processors: 2, ram_mib: 4096, scratch_gib: 8, root_workload: false, network: "default" },
    });
    await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Host",
      execution: "host",
    });
    const listed = await host.call("vm/list", { workspace_id: workspace.workspace_id });
    expect(listed.sessions.map((s) => [s.session_id, s.title])).toEqual([[vmSession.session_id, "Agent VM"]]);
    expect(listed.sessions[0]?.status.session_id).toBe(vmSession.session_id);
  });
});
