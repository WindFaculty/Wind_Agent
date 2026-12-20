import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { VmExecInfo, VmProcess } from "../../generated/protocol";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import type { ChatItemState, SessionRecord } from "../../state/sessionStore";
import {
  VmConsoleSection,
  VmExecCard,
  VmProcessTable,
  VmScreen,
} from "./VmScreen";
import {
  filterProcesses,
  formatDurationSeconds,
  formatElapsed,
  lastLines,
  selectProcesses,
  sortProcesses,
  toolOutputForCall,
} from "./vmScreenCore";
import { vmScreenText } from "./vmScreenText";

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

function toolItem(toolCallId: string, outputPreview?: string): ChatItemState {
  return {
    itemId: `item-${toolCallId}`,
    seq: 1,
    kind: "tool",
    text: "",
    complete: false,
    tool: {
      toolCallId,
      tool: "run_command",
      title: "cargo test",
      kind: "exec",
      status: "running",
      ...(outputPreview === undefined ? {} : { outputPreview }),
    },
  };
}

function exec(partial: Partial<VmExecInfo> = {}): VmExecInfo {
  return {
    exec_id: "exec-1",
    session_id: "s1",
    command: "cargo test --workspace",
    cwd_guest: "/work",
    started_ms: 1_000,
    stdin_open: true,
    ...partial,
  };
}

describe("formatElapsed", () => {
  it("định dạng giây, phút và giờ; thời gian âm kẹp về 0", () => {
    expect(formatDurationSeconds(0)).toBe("0 s");
    expect(formatDurationSeconds(12)).toBe("12 s");
    expect(formatDurationSeconds(65)).toBe("1 ph 05 s");
    expect(formatDurationSeconds(3_725)).toBe("1 h 02 ph 05 s");
    expect(formatDurationSeconds(-4)).toBe("0 s");
    expect(formatElapsed(1_000, 1_000 + 65_000)).toBe("1 ph 05 s");
    expect(formatElapsed(5_000, 1_000)).toBe("0 s");
  });
});

const PROCESSES: VmProcess[] = [
  {
    pid: 20,
    user: "agent",
    cpu_percent_x100: 1_200,
    rss_bytes: 2_048,
    elapsed_s: 5,
    command: "cargo test --workspace",
  },
  {
    pid: 10,
    user: "root",
    cpu_percent_x100: 5_500,
    rss_bytes: 5 * 1024 * 1024,
    elapsed_s: 65,
    command: "/sbin/init",
  },
  {
    pid: 30,
    user: "agent",
    cpu_percent_x100: 1_200,
    rss_bytes: 512,
    elapsed_s: 2,
    command: "bash",
  },
];

describe("tiến trình guest", () => {
  it("sắp theo CPU giảm dần, hoà thì PID tăng dần", () => {
    expect(sortProcesses(PROCESSES).map((entry) => entry.pid)).toEqual([10, 20, 30]);
  });

  it("lọc theo PID, người dùng hoặc lệnh, không phân biệt hoa thường", () => {
    expect(filterProcesses(PROCESSES, "AGENT").map((entry) => entry.pid)).toEqual([20, 30]);
    expect(filterProcesses(PROCESSES, "cargo").map((entry) => entry.pid)).toEqual([20]);
    expect(filterProcesses(PROCESSES, " init ").map((entry) => entry.pid)).toEqual([10]);
    expect(filterProcesses(PROCESSES, "").length).toBe(3);
    expect(selectProcesses(PROCESSES, "zzz")).toEqual([]);
    expect(selectProcesses(PROCESSES, "agent").map((entry) => entry.pid)).toEqual([20, 30]);
  });
});

describe("output lệnh và công cụ", () => {
  it("lấy hai dòng không rỗng cuối cùng", () => {
    expect(lastLines(undefined)).toBeUndefined();
    expect(lastLines("  \n\n ")).toBeUndefined();
    expect(lastLines("một\n\nhai\nba\n\n")).toBe("hai\nba");
    expect(lastLines("a\nb\nc", 2)).toBe("b\nc");
    expect(lastLines("chỉ một")).toBe("chỉ một");
  });

  it("tìm output trực tiếp của tool call trong bản ghi phiên", () => {
    const items: Record<string, ChatItemState> = {
      a: toolItem("c1", "dòng 1\ndòng 2"),
      b: toolItem("c2"),
    };
    const store = record({ items });
    expect(toolOutputForCall(store, "c1")).toBe("dòng 1\ndòng 2");
    expect(toolOutputForCall(store, "c2")).toBeUndefined();
    expect(toolOutputForCall(store, "missing")).toBeUndefined();
    expect(toolOutputForCall(store, undefined)).toBeUndefined();
    expect(toolOutputForCall(undefined, "c1")).toBeUndefined();
  });
});

describe("phần trình bày màn hình", () => {
  it("thẻ lệnh hiện lệnh, thư mục guest, thời gian, phiên gọi và placeholder đầu ra", () => {
    const markup = renderToStaticMarkup(
      <VmExecCard sessionId="s1" exec={exec()} output={undefined} now={66_000} />,
    );
    expect(markup).toContain("cargo test --workspace");
    expect(markup).toContain("/work");
    expect(markup).toContain("1 ph 05 s");
    expect(markup).toContain(vmScreenText.mainSession);
    expect(markup).not.toContain(vmScreenText.subagent);
    expect(markup).toContain(vmScreenText.outputPending);
    expect(markup).toContain(vmScreenText.cancelExec);
    expect(markup).toContain(vmScreenText.sendEof);
    expect(markup).not.toMatch(/data-testid="vm-stdin-input"[^>]*disabled/);
    expect(markup).not.toMatch(/data-testid="vm-stdin-eof"[^>]*disabled/);
  });

  it("thẻ lệnh của sub-agent có nhãn sub-agent và terminal đầu ra", () => {
    const markup = renderToStaticMarkup(
      <VmExecCard
        sessionId="root"
        exec={exec({ session_id: "child", stdin_open: false })}
        output={"bước 1\nbước 2"}
        now={2_000}
      />,
    );
    expect(markup).toContain(vmScreenText.subagent);
    expect(markup).toContain("bước 1\nbước 2");
    expect(markup).toContain('data-testid="vm-exec-output"');
    expect(markup).toMatch(/data-testid="vm-stdin-input"[^>]*disabled/);
    expect(markup).toMatch(/data-testid="vm-stdin-eof"[^>]*disabled/);
  });

  it("lệnh detached có nhãn từ lần chạy trước, trạng thái, xem output và bỏ khi đã thoát", () => {
    const running = renderToStaticMarkup(
      <VmExecCard
        sessionId="s1"
        exec={exec({
          exec_id: "guest-e1",
          detached: true,
          state: "running",
          stdin_open: true,
        })}
        output={undefined}
        now={66_000}
      />,
    );
    expect(running).toContain(vmScreenText.detachedBadge);
    expect(running).toContain(vmScreenText.detachedRunning);
    expect(running).toContain(vmScreenText.viewOutput);
    expect(running).toContain('data-testid="vm-exec-output-load"');
    expect(running).toContain('data-testid="vm-exec-cancel"');
    expect(running).not.toMatch(/data-testid="vm-exec-cancel"[^>]*disabled/);
    expect(running).not.toContain('data-testid="vm-exec-forget"');
    expect(running).not.toContain('data-testid="vm-stdin-input"');

    const exited = renderToStaticMarkup(
      <VmExecCard
        sessionId="s1"
        exec={exec({
          exec_id: "guest-e2",
          detached: true,
          state: "exited",
          exit_code: 7,
          stdin_open: false,
        })}
        output={undefined}
        now={66_000}
      />,
    );
    expect(exited).toContain(vmScreenText.detachedBadge);
    expect(exited).toContain(vmScreenText.detachedExited(7));
    expect(exited).toContain('data-testid="vm-exec-forget"');
    expect(exited).toContain(vmScreenText.forgetExec);
    expect(exited).toMatch(/data-testid="vm-exec-cancel"[^>]*disabled/);
  });

  it("bảng tiến trình sắp CPU giảm dần và lọc được", () => {
    const markup = renderToStaticMarkup(<VmProcessTable processes={PROCESSES} filter="" />);
    expect(markup).toContain("55.0%");
    expect(markup).toContain("5.0 MiB");
    expect(markup).toContain("1 ph 05 s");
    expect(markup).toContain("/sbin/init");
    expect(markup.indexOf("/sbin/init")).toBeLessThan(markup.indexOf("cargo test --workspace"));

    const filtered = renderToStaticMarkup(<VmProcessTable processes={PROCESSES} filter="bash" />);
    expect(filtered).toContain("bash");
    expect(filtered).not.toContain("/sbin/init");

    const noMatch = renderToStaticMarkup(<VmProcessTable processes={PROCESSES} filter="zzz" />);
    expect(noMatch).toContain(vmScreenText.processesNoMatch);

    const empty = renderToStaticMarkup(<VmProcessTable processes={[]} filter="" />);
    expect(empty).toContain(vmScreenText.processesEmpty);
  });

  it("console thu gọn mặc định, có làm mới, nội dung và ghi chú cắt bớt", () => {
    const closed = renderToStaticMarkup(
      <VmConsoleSection
        open={false}
        onToggle={() => {}}
        text=""
        truncated={false}
        loading={false}
        error={undefined}
        onRefresh={() => {}}
      />,
    );
    expect(closed).toContain(vmScreenText.consoleTitle);
    expect(closed).toContain(vmScreenText.consoleRefresh);
    expect(closed).toContain(vmScreenText.consoleEmpty);
    expect(closed).not.toContain(" open=");

    const open = renderToStaticMarkup(
      <VmConsoleSection
        open
        onToggle={() => {}}
        text="boot log"
        truncated
        loading
        error="hỏng"
        onRefresh={() => {}}
      />,
    );
    expect(open).toContain("boot log");
    expect(open).toContain(vmScreenText.consoleTruncated);
    expect(open).toContain(vmScreenText.consoleLoading);
    expect(open).toContain('role="alert"');
    expect(open).toContain("hỏng");
  });

  it("màn hình có đủ ba khu vực và ghi chú hủy chỉ dừng một lệnh", () => {
    const markup = renderToStaticMarkup(<VmScreen sessionId="s1" />);
    expect(markup).toContain('data-testid="vm-screen"');
    expect(markup).toContain(vmScreenText.execSection);
    expect(markup).toContain(vmScreenText.processSection);
    expect(markup).toContain(vmScreenText.cancelNote);
    expect(markup).toContain(vmScreenText.consoleTitle);
  });
});

describe("vm/exec_list, exec_cancel, exec_stdin, processes, console (host giả lập)", () => {
  it("phục vụ dữ liệu giả lập cho phiên máy ảo có lượt đang chạy", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const session = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Agent VM",
      execution: "vm",
      vm: { processors: 2, ram_mib: 4096, scratch_gib: 8, root_workload: false, network: "default" },
    });
    const prompt = await host.call("session/prompt", {
      session_id: session.session_id,
      client_request_id: crypto.randomUUID(),
      content: [{ type: "text", text: "Chạy kiểm thử" }],
    });

    const listed = await host.call("vm/exec_list", { session_id: session.session_id });
    expect(listed.execs).toHaveLength(1);
    const current = listed.execs[0]!;
    expect(current.exec_id.length).toBeGreaterThan(0);
    expect(current.command).toBe("cargo test --workspace");
    expect(current.cwd_guest).toBe("/work");
    expect(current.stdin_open).toBe(true);
    expect(current.started_ms).toBeLessThanOrEqual(Date.now());

    const stdin = await host.call("vm/exec_stdin", {
      session_id: session.session_id,
      exec_id: current.exec_id,
      data: "yes\n",
    });
    expect(stdin).toEqual({ accepted_bytes: 4, stdin_open: true });
    const eof = await host.call("vm/exec_stdin", {
      session_id: session.session_id,
      exec_id: current.exec_id,
      data: "",
      close: true,
    });
    expect(eof).toEqual({ accepted_bytes: 0, stdin_open: false });

    const processes = await host.call("vm/processes", { session_id: session.session_id });
    expect(processes.processes.length).toBeGreaterThanOrEqual(3);
    expect(processes.processes.every((entry) => entry.pid > 0 && entry.command.length > 0))
      .toBe(true);

    const consoleLog = await host.call("vm/console", { session_id: session.session_id });
    expect(consoleLog.text.length).toBeGreaterThan(0);
    expect(consoleLog.truncated).toBe(false);

    expect(
      (await host.call("vm/exec_cancel", {
        session_id: session.session_id,
        exec_id: current.exec_id,
      })).cancelled,
    ).toBe(true);
    expect(
      (await host.call("vm/exec_cancel", {
        session_id: session.session_id,
        exec_id: current.exec_id,
      })).cancelled,
    ).toBe(false);
    expect((await host.call("vm/exec_list", { session_id: session.session_id })).execs).toEqual([]);

    const output = await host.call("vm/exec_output", {
      session_id: session.session_id,
      exec_id: current.exec_id,
      max_bytes: 1024,
    });
    expect(output.text).toContain(current.exec_id);
    expect(output.state).toBe("exited");
    const forgotten = await host.call("vm/exec_forget", {
      session_id: session.session_id,
      exec_id: current.exec_id,
    });
    expect(forgotten.forgotten).toBe(true);

    const hostSession = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Host",
      execution: "host",
    });
    expect(
      (await host.call("vm/exec_list", { session_id: hostSession.session_id })).execs,
    ).toEqual([]);
    expect(
      (await host.call("vm/processes", { session_id: hostSession.session_id })).processes,
    ).toEqual([]);
    expect(
      (await host.call("vm/console", { session_id: hostSession.session_id })).text,
    ).toBe("");

    await host.call("session/cancel", {
      session_id: session.session_id,
      turn_id: prompt.turn_id,
    });
  });
});
