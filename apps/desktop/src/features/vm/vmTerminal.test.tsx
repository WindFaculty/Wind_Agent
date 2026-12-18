import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { VmTerminalView } from "./VmTerminal";
import {
  decodeBase64Bytes,
  encodeBase64Bytes,
  VmTerminalConnection,
  type VmTerminalApi,
  type VmTerminalReadReply,
} from "./vmTerminalCore";
import { vmTerminalText } from "./vmTerminalText";

function decodeText(dataBase64: string): string {
  return new TextDecoder().decode(decodeBase64Bytes(dataBase64));
}

function encodeText(text: string): string {
  return encodeBase64Bytes(new TextEncoder().encode(text));
}

function baseApi(overrides: Partial<VmTerminalApi> = {}): {
  api: VmTerminalApi;
  calls: string[][];
} {
  const calls: string[][] = [];
  const api: VmTerminalApi = {
    open: async (_sessionId, cols, rows) => {
      calls.push(["open", String(cols), String(rows)]);
      return "term-1";
    },
    read: async (_sessionId, terminalId, offset) => {
      calls.push(["read", terminalId, String(offset)]);
      return { data_base64: "", next_offset: offset, exited: false };
    },
    write: async (_sessionId, terminalId, dataBase64) => {
      calls.push(["write", terminalId, decodeText(dataBase64)]);
    },
    resize: async (_sessionId, terminalId, cols, rows) => {
      calls.push(["resize", terminalId, String(cols), String(rows)]);
    },
    close: async (_sessionId, terminalId) => {
      calls.push(["close", terminalId]);
    },
    ...overrides,
  };
  return { api, calls };
}

describe("VmTerminalConnection", () => {
  it("mở terminal, poll theo offset tuyệt đối, nhận hết dữ liệu rồi mới dừng khi lệnh thoát", async () => {
    const replies: VmTerminalReadReply[] = [
      { data_base64: encodeText("hel"), next_offset: 3, exited: false },
      { data_base64: encodeText("lo"), next_offset: 5, exited: true, exit_code: 0 },
      { data_base64: "", next_offset: 5, exited: true, exit_code: 0 },
      { data_base64: encodeText("không đọc nữa"), next_offset: 99, exited: false },
    ];
    const { api, calls } = baseApi({
      read: async (_sessionId, terminalId, offset) => {
        calls.push(["read", terminalId, String(offset)]);
        return replies.shift()!;
      },
    });
    const chunks: string[] = [];
    const phases: string[] = [];
    const connection = new VmTerminalConnection({
      api,
      sessionId: "s1",
      autoPoll: false,
      onData: (bytes) => chunks.push(new TextDecoder().decode(bytes)),
      onPhase: (phase, detail) => phases.push(detail === undefined ? phase : `${phase}:${detail}`),
    });

    await connection.open(80, 24);
    expect(connection.phase).toBe("open");
    expect(calls[0]).toEqual(["open", "80", "24"]);

    await connection.pollOnce();
    expect(chunks).toEqual(["hel"]);
    expect(connection.currentOffset).toBe(3);
    expect(calls[1]).toEqual(["read", "term-1", "0"]);

    await connection.pollOnce();
    expect(chunks).toEqual(["hel", "lo"]);
    expect(connection.currentOffset).toBe(5);
    expect(calls[2]).toEqual(["read", "term-1", "3"]);
    expect(connection.phase).toBe("open");
    expect(phases).not.toContain("exited:0");

    await connection.pollOnce();
    expect(calls[3]).toEqual(["read", "term-1", "5"]);
    expect(connection.phase).toBe("exited");
    expect(phases).toContain("exited:0");

    await connection.pollOnce();
    expect(calls.filter((call) => call[0] === "read")).toHaveLength(3);

    await connection.close();
    expect(connection.phase).toBe("closed");
    expect(calls.at(-1)).toEqual(["close", "term-1"]);
    await connection.pollOnce();
    expect(calls.filter((call) => call[0] === "read")).toHaveLength(3);
  });

  it("gửi phím base64, resize một lần theo kích thước và đóng đúng terminal", async () => {
    const { api, calls } = baseApi();
    const connection = new VmTerminalConnection({
      api,
      sessionId: "s1",
      autoPoll: false,
      onData: () => {},
      onPhase: () => {},
    });
    await connection.open(80, 24);
    await connection.write("ls\n");
    await connection.write(new Uint8Array([0x61, 0x62]));
    expect(calls.filter((call) => call[0] === "write")).toEqual([
      ["write", "term-1", "ls\n"],
      ["write", "term-1", "ab"],
    ]);

    await connection.resize(120, 40);
    await connection.resize(120, 40);
    expect(calls.filter((call) => call[0] === "resize")).toEqual([
      ["resize", "term-1", "120", "40"],
    ]);

    await connection.close();
    await connection.write("sau khi đóng");
    expect(calls.filter((call) => call[0] === "write")).toHaveLength(2);
    expect(calls.filter((call) => call[0] === "close")).toEqual([["close", "term-1"]]);
  });

  it("dừng poll khi tab ẩn và poll bù một lần khi hiện lại", async () => {
    const listeners = new Set<() => void>();
    const fakeDocument = {
      visibilityState: "visible" as "visible" | "hidden",
      addEventListener: (_event: string, listener: () => void) => {
        listeners.add(listener);
      },
      removeEventListener: (_event: string, listener: () => void) => {
        listeners.delete(listener);
      },
    };
    const original = (globalThis as { document?: unknown }).document;
    Object.defineProperty(globalThis, "document", {
      value: fakeDocument,
      configurable: true,
      writable: true,
    });
    const changeVisibility = (state: "visible" | "hidden") => {
      fakeDocument.visibilityState = state;
      for (const listener of listeners) listener();
    };
    let reads = 0;
    const { api } = baseApi({
      read: async (_sessionId, _terminalId, offset) => {
        reads += 1;
        return { data_base64: "", next_offset: offset, exited: false };
      },
    });
    const connection = new VmTerminalConnection({
      api,
      sessionId: "s1",
      pollIntervalMs: 10,
      onData: () => {},
      onPhase: () => {},
    });
    try {
      await connection.open(80, 24);
      await new Promise((resolve) => setTimeout(resolve, 35));
      expect(reads).toBeGreaterThan(0);

      changeVisibility("hidden");
      const hiddenReads = reads;
      await new Promise((resolve) => setTimeout(resolve, 50));
      expect(reads).toBe(hiddenReads);

      changeVisibility("visible");
      expect(reads).toBe(hiddenReads + 1);
      await new Promise((resolve) => setTimeout(resolve, 35));
      expect(reads).toBeGreaterThan(hiddenReads + 1);
    } finally {
      await connection.close();
      Object.defineProperty(globalThis, "document", {
        value: original,
        configurable: true,
        writable: true,
      });
    }
  });

  it("lỗi mở terminal đi vào trạng thái error kèm lời nhắn RPC", async () => {
    const { api } = baseApi({
      open: async () => {
        throw new Error(vmTerminalText.hint);
      },
    });
    const phases: string[] = [];
    const connection = new VmTerminalConnection({
      api,
      sessionId: "s1",
      autoPoll: false,
      onData: () => {},
      onPhase: (phase, detail) => phases.push(detail === undefined ? phase : `${phase}:${detail}`),
    });
    await connection.open(80, 24);
    expect(connection.phase).toBe("error");
    expect(phases.at(-1)).toContain("error:");
  });

  it("lỗi đọc dừng poll, lỗi gửi phím báo qua onError mà không đóng terminal", async () => {
    const { api } = baseApi({
      read: async () => {
        throw new Error("mất kết nối guestd");
      },
      write: async () => {
        throw new Error("terminal đã đóng");
      },
    });
    const errors: string[] = [];
    const phases: string[] = [];
    const connection = new VmTerminalConnection({
      api,
      sessionId: "s1",
      autoPoll: false,
      onData: () => {},
      onPhase: (phase, detail) => phases.push(detail === undefined ? phase : `${phase}:${detail}`),
      onError: (message) => errors.push(message),
    });
    await connection.open(80, 24);
    await connection.pollOnce();
    expect(connection.phase).toBe("error");
    expect(phases.at(-1)).toContain("mất kết nối guestd");

    const writer = new VmTerminalConnection({
      api: baseApi({
        write: async () => {
          throw new Error("terminal đã đóng");
        },
      }).api,
      sessionId: "s1",
      autoPoll: false,
      onData: () => {},
      onPhase: () => {},
      onError: (message) => errors.push(message),
    });
    await writer.open(80, 24);
    await writer.write("x");
    expect(errors).toContain("terminal đã đóng");
    expect(writer.phase).toBe("open");
  });
});

describe("VmTerminalView", () => {
  it("trạng thái rỗng có nút Mở terminal và ghi chú", () => {
    const markup = renderToStaticMarkup(
      <VmTerminalView phase="idle" onOpen={() => {}} onClose={() => {}} />,
    );
    expect(markup).toContain(vmTerminalText.title);
    expect(markup).toContain(vmTerminalText.open);
    expect(markup).toContain(vmTerminalText.hint);
    expect(markup).toContain('data-testid="vm-terminal-open"');
    expect(markup).not.toContain('data-testid="vm-terminal-screen"');
  });

  it("đang mở/đã mở có nút đóng và khung màn hình terminal", () => {
    for (const phase of ["opening", "open"] as const) {
      const markup = renderToStaticMarkup(
        <VmTerminalView phase={phase} onOpen={() => {}} onClose={() => {}} />,
      );
      expect(markup).toContain(vmTerminalText.close);
      expect(markup).toContain('data-testid="vm-terminal-screen"');
      expect(markup).toContain(
        phase === "opening" ? vmTerminalText.statusOpening : vmTerminalText.statusOpen,
      );
    }
  });

  it("terminal đã thoát hiện mã thoát; trạng thái lỗi hiện thông điệp và nút thử lại", () => {
    const exited = renderToStaticMarkup(
      <VmTerminalView phase="exited" detail="0" onOpen={() => {}} onClose={() => {}} />,
    );
    expect(exited).toContain(vmTerminalText.statusExited);
    expect(exited).toContain(vmTerminalText.exitedWithCode("0"));

    const failed = renderToStaticMarkup(
      <VmTerminalView
        phase="error"
        error="Terminal cần daemon guest (phiên root, mạng Default)"
        onOpen={() => {}}
        onClose={() => {}}
      />,
    );
    expect(failed).toContain(vmTerminalText.statusError);
    expect(failed).toContain(vmTerminalText.failed);
    expect(failed).toContain("Terminal cần daemon guest (phiên root, mạng Default)");
    expect(failed).toContain('data-testid="vm-terminal-retry"');
  });
});

describe("vm/terminal_* (host giả lập)", () => {
  it("mở/đọc/ghi/resize/đóng terminal của phiên root và từ chối phiên không root", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const session = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Root VM",
      execution: "vm",
      vm: {
        processors: 2,
        ram_mib: 4096,
        scratch_gib: 8,
        root_workload: true,
        network: "default",
      },
    });
    const opened = await host.call("vm/terminal_open", {
      session_id: session.session_id,
      cols: 80,
      rows: 24,
    });
    expect(opened.terminal_id.length).toBeGreaterThan(0);
    const first = await host.call("vm/terminal_read", {
      session_id: session.session_id,
      terminal_id: opened.terminal_id,
      offset: 0,
    });
    expect(decodeText(first.data_base64)).toContain("giả lập");
    expect(first.next_offset).toBeGreaterThan(0);
    expect(first.exited).toBe(false);

    await host.call("vm/terminal_write", {
      session_id: session.session_id,
      terminal_id: opened.terminal_id,
      data_base64: encodeText("echo 1\r"),
    });
    const second = await host.call("vm/terminal_read", {
      session_id: session.session_id,
      terminal_id: opened.terminal_id,
      offset: first.next_offset,
    });
    expect(decodeText(second.data_base64)).toContain("echo 1");
    expect(second.next_offset).toBeGreaterThan(Number(first.next_offset));

    const resized = await host.call("vm/terminal_resize", {
      session_id: session.session_id,
      terminal_id: opened.terminal_id,
      cols: 100,
      rows: 30,
    });
    expect(resized).toEqual({ cols: 100, rows: 30 });
    const closed = await host.call("vm/terminal_close", {
      session_id: session.session_id,
      terminal_id: opened.terminal_id,
    });
    expect(closed.terminal_id).toBe(opened.terminal_id);

    const nonRoot = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Non-root VM",
      execution: "vm",
      vm: {
        processors: 2,
        ram_mib: 4096,
        scratch_gib: 8,
        root_workload: false,
        network: "default",
      },
    });
    await expect(
      host.call("vm/terminal_open", { session_id: nonRoot.session_id, cols: 80, rows: 24 }),
    ).rejects.toThrow("Terminal cần daemon guest");
  });
});
