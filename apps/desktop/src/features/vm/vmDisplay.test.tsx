import { describe, expect, it, mock } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { VmDisplayView, VmDisplaySection, displayPhaseLabel } from "./VmDisplayPanel";
import { VmDisplayConnection, type VmDisplayPhase } from "./vmDisplayCore";
import { vmText } from "./vmText";

type Listener = (event: unknown) => void;

class FakeRfb {
  static instances: FakeRfb[] = [];
  scaleViewport = false;
  viewOnly = false;
  disconnected = false;
  private listeners = new Map<string, Set<Listener>>();
  readonly target: unknown;
  readonly url: string;

  constructor(target: unknown, url: string) {
    this.target = target;
    this.url = url;
    FakeRfb.instances.push(this);
  }

  addEventListener(type: string, listener: Listener): void {
    const set = this.listeners.get(type) ?? new Set<Listener>();
    set.add(listener);
    this.listeners.set(type, set);
  }

  removeEventListener(type: string, listener: Listener): void {
    this.listeners.get(type)?.delete(listener);
  }

  disconnect(): void {
    this.disconnected = true;
  }

  emit(type: string, event: unknown = {}): void {
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }
}

mock.module("@novnc/novnc", () => ({ default: FakeRfb }));

function waitFor(check: () => boolean, timeoutMs = 3_000): Promise<void> {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (check()) {
        clearInterval(timer);
        resolve();
      } else if (Date.now() - started > timeoutMs) {
        clearInterval(timer);
        reject(new Error("timeout"));
      }
    }, 10);
  });
}

describe("VmDisplayConnection (noVNC giả lập)", () => {
  it("nạp động noVNC, bật scaleViewport, đồng bộ viewOnly và tự nối lại khi mất kết nối", async () => {
    FakeRfb.instances = [];
    const phases: VmDisplayPhase[] = [];
    const details: string[] = [];
    const retries: (() => void)[] = [];
    const target = {} as unknown as HTMLElement;
    const connection = new VmDisplayConnection({
      target,
      url: "ws://127.0.0.1:5901/?token=abc",
      viewOnly: true,
      onPhase: (phase, detail) => {
        phases.push(phase);
        if (detail !== undefined) details.push(detail);
      },
      schedule: (callback) => {
        retries.push(callback);
        return () => {};
      },
    });

    await connection.start();
    await waitFor(() => FakeRfb.instances.length === 1);
    const first = FakeRfb.instances[0]!;
    expect(first.target).toBe(target);
    expect(first.url).toBe("ws://127.0.0.1:5901/?token=abc");
    expect(first.scaleViewport).toBe(true);
    expect(first.viewOnly).toBe(true);
    expect(phases[0]).toBe("starting");

    first.emit("connect");
    expect(phases).toContain("connected");

    connection.setViewOnly(false);
    expect(first.viewOnly).toBe(false);

    first.emit("disconnect");
    expect(phases).toContain("disconnected");
    expect(retries).toHaveLength(1);

    retries[0]!();
    await waitFor(() => FakeRfb.instances.length === 2);
    const second = FakeRfb.instances[1]!;
    expect(second.viewOnly).toBe(false);
    expect(second.scaleViewport).toBe(true);

    connection.stop();
    expect(second.disconnected).toBe(true);
    second.emit("disconnect");
    expect(retries).toHaveLength(1);
    expect(details).toEqual([]);
  });

  it("xin vé mới trước mỗi lần (tái) kết nối thay vì dùng lại URL cũ", async () => {
    FakeRfb.instances = [];
    const retries: (() => void)[] = [];
    const urls = [
      "ws://127.0.0.1:5901/?token=ve-1",
      "ws://127.0.0.1:5901/?token=ve-2",
    ];
    let issued = 0;
    const connection = new VmDisplayConnection({
      target: {} as unknown as HTMLElement,
      url: "ws://127.0.0.1:5901/?token=ve-0",
      refreshUrl: async () => {
        const next = urls[issued] ?? urls[urls.length - 1]!;
        issued += 1;
        return next;
      },
      viewOnly: true,
      onPhase: () => {},
      schedule: (callback) => {
        retries.push(callback);
        return () => {};
      },
    });

    await connection.start();
    await waitFor(() => FakeRfb.instances.length === 1);
    expect(FakeRfb.instances[0]!.url).toBe("ws://127.0.0.1:5901/?token=ve-1");

    FakeRfb.instances[0]!.emit("disconnect");
    expect(retries).toHaveLength(1);
    retries[0]!();
    await waitFor(() => FakeRfb.instances.length === 2);
    expect(FakeRfb.instances[1]!.url).toBe("ws://127.0.0.1:5901/?token=ve-2");
    connection.stop();
  });

  it("lỗi nạp noVNC đi ra trạng thái error kèm lý do", async () => {
    const phases: VmDisplayPhase[] = [];
    const details: string[] = [];
    const connection = new VmDisplayConnection({
      target: {} as unknown as HTMLElement,
      url: "ws://127.0.0.1:5901/?token=abc",
      viewOnly: true,
      loadRfb: async () => {
        throw new Error("không tải được noVNC");
      },
      onPhase: (phase, detail) => {
        phases.push(phase);
        if (detail !== undefined) details.push(detail);
      },
    });
    await connection.start();
    expect(phases[phases.length - 1]).toBe("error");
    expect(details).toEqual(["không tải được noVNC"]);
  });
});

describe("VmDisplayView", () => {
  const base = {
    viewOnly: true,
    guestConnected: false,
    viewerActive: false,
    onOpen: () => {},
    onClose: () => {},
    onViewOnly: () => {},
  };

  it("trạng thái rỗng có nút Mở màn hình và ghi chú", () => {
    const markup = renderToStaticMarkup(<VmDisplayView {...base} phase="idle" />);
    expect(markup).toContain(vmText.displayTitle);
    expect(markup).toContain(vmText.displayOpen);
    expect(markup).toContain(vmText.displayHint);
    expect(markup).toContain('data-testid="vm-display-open"');
  });

  it("đang khởi động ghi rõ cài gói lần đầu 1–2 phút, có chuyển chế độ và nút Đóng", () => {
    const markup = renderToStaticMarkup(
      <VmDisplayView {...base} phase="starting" viewerActive />,
    );
    expect(markup).toContain(vmText.displayStarting);
    expect(markup).toContain(vmText.displayStartingNote);
    expect(markup).toContain("1–2 phút");
    expect(markup).toContain(vmText.displayViewOnly);
    expect(markup).toContain(vmText.displayControl);
    expect(markup).toContain(vmText.displayClose);
    expect(markup).toContain('data-testid="vm-display-viewer"');
    expect(markup).toContain('aria-pressed="true"');
    // Mặc định agent giữ quyền điều khiển: nhãn chỉ xem và nút giành quyền.
    expect(markup).toContain(vmText.displayOnlyAgent);
    expect(markup).toContain(vmText.displayTakeControl);
    expect(markup).toContain('data-testid="vm-display-take-control"');
  });

  it("khi người dùng giữ quyền điều khiển có nút Trả quyền cho agent", () => {
    const markup = renderToStaticMarkup(
      <VmDisplayView {...base} phase="connected" holder="human" onLease={() => {}} />,
    );
    expect(markup).toContain(vmText.displayReleaseControl);
    expect(markup).toContain('data-testid="vm-display-release-control"');
    expect(markup).not.toContain(vmText.displayOnlyAgent);
    expect(markup).not.toContain('data-testid="vm-display-take-control"');
  });

  it("lỗi đổi quyền điều khiển hiện thông báo", () => {
    const markup = renderToStaticMarkup(
      <VmDisplayView {...base} phase="connected" holder="agent" leaseError="hết phiên" />,
    );
    expect(markup).toContain(`${vmText.displayLeaseFailed}: hết phiên`);
  });

  it("đã kết nối và mất kết nối dùng nhãn tiếng Việt tương ứng", () => {
    expect(displayPhaseLabel("connected")).toBe(vmText.displayConnected);
    expect(displayPhaseLabel("disconnected")).toBe(vmText.displayDisconnected);
    const connected = renderToStaticMarkup(<VmDisplayView {...base} phase="connected" />);
    expect(connected).toContain(vmText.displayConnected);
    const lost = renderToStaticMarkup(<VmDisplayView {...base} phase="disconnected" />);
    expect(lost).toContain(vmText.displayDisconnected);
  });

  it("trạng thái lỗi hiện thông điệp RPC và nút Thử lại", () => {
    const markup = renderToStaticMarkup(
      <VmDisplayView {...base} phase="error" error="máy ảo chưa hỗ trợ guest service" />,
    );
    expect(markup).toContain(vmText.displayError);
    expect(markup).toContain(`${vmText.displayFailed}: máy ảo chưa hỗ trợ guest service`);
    expect(markup).toContain(vmText.displayRetry);
    expect(markup).toContain('data-testid="vm-display-retry"');
  });

  it("VmDisplaySection render được ở SSR (trạng thái ban đầu)", () => {
    const markup = renderToStaticMarkup(<VmDisplaySection sessionId="s1" />);
    expect(markup).toContain('data-testid="vm-display"');
    expect(markup).toContain(vmText.displayOpen);
  });
});

describe("vm/display_open, vm/display_close, vm/display_status (host giả lập)", () => {
  it("phiên máy ảo dùng chung (shared_vm) vẫn mở/đóng màn hình và hiện trong session/list", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const shared = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Shared VM GUI",
      execution: "vm",
      vm: {
        processors: 2,
        ram_mib: 4096,
        scratch_gib: 8,
        root_workload: true,
        network: "default",
        gui: true,
      },
    });
    const listed = await host.call("session/list", {
      workspace_id: workspace.workspace_id,
    });
    const summary = listed.sessions.find(
      (entry) => entry.session_id === shared.session_id,
    );
    expect(summary?.shared_vm).toBe(true);
    expect(summary?.execution).toBe("vm");

    const opened = await host.call("vm/display_open", {
      session_id: shared.session_id,
    });
    expect(opened.ws_url).toMatch(/^ws:\/\/127\.0\.0\.1:\d+\/\?token=[0-9a-f]{64}$/);
    expect(opened.state).toBe("connected");

    const screen = await host.call("vm/exec_list", { session_id: shared.session_id });
    expect(Array.isArray(screen.execs)).toBe(true);
    const closed = await host.call("vm/display_close", {
      session_id: shared.session_id,
    });
    expect(closed.session_id).toBe(shared.session_id);
  });

  it("mở/đóng/trạng thái cho phiên máy ảo root và từ chối phiên không root", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const rootSession = await host.call("session/new", {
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
    const opened = await host.call("vm/display_open", {
      session_id: rootSession.session_id,
    });
    expect(opened.session_id).toBe(rootSession.session_id);
    expect(opened.ws_url).toMatch(/^ws:\/\/127\.0\.0\.1:\d+\/\?token=[0-9a-f]{64}$/);
    expect(opened.state).toBe("connected");
    expect(opened.holder).toBe("agent");

    const status = await host.call("vm/display_status", {
      session_id: rootSession.session_id,
    });
    expect(status).toEqual({
      session_id: rootSession.session_id,
      guest_connected: true,
      viewer_connected: true,
      holder: "agent",
    });

    const leased = await host.call("vm/display_lease", {
      session_id: rootSession.session_id,
      holder: "human",
    });
    expect(leased).toEqual({
      session_id: rootSession.session_id,
      holder: "human",
    });
    const humanStatus = await host.call("vm/display_status", {
      session_id: rootSession.session_id,
    });
    expect(humanStatus.holder).toBe("human");

    const ticket = await host.call("vm/display_ticket", {
      session_id: rootSession.session_id,
    });
    expect(ticket.ws_url).toMatch(/^ws:\/\/127\.0\.0\.1:\d+\/\?token=[0-9a-f]{64}$/);
    expect(ticket.ws_url).not.toBe(opened.ws_url);

    const closed = await host.call("vm/display_close", {
      session_id: rootSession.session_id,
    });
    expect(closed.session_id).toBe(rootSession.session_id);
    const after = await host.call("vm/display_status", {
      session_id: rootSession.session_id,
    });
    expect(after.guest_connected).toBe(false);
    expect(after.viewer_connected).toBe(false);
    expect(after.holder).toBe("agent");
    await expect(
      host.call("vm/display_ticket", { session_id: rootSession.session_id }),
    ).rejects.toThrow("chưa mở");
    await expect(
      host.call("vm/display_lease", { session_id: rootSession.session_id, holder: "human" }),
    ).rejects.toThrow("màn hình");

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
      host.call("vm/display_open", { session_id: nonRoot.session_id }),
    ).rejects.toThrow("root_workload");

    const offline = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Offline VM",
      execution: "vm",
      vm: {
        processors: 2,
        ram_mib: 4096,
        scratch_gib: 8,
        root_workload: true,
        network: "offline",
      },
    });
    await expect(
      host.call("vm/display_open", { session_id: offline.session_id }),
    ).rejects.toThrow("Default");

    const hostSession = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Host",
    });
    await expect(
      host.call("vm/display_open", { session_id: hostSession.session_id }),
    ).rejects.toThrow("máy ảo");
  });
});
