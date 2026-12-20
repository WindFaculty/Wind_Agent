import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { VmFeaturesList } from "./VmFeaturesList";
import type { VmFeatureView } from "./useVmStatus";
import { vmText } from "./vmText";

describe("VmFeaturesList", () => {
  it("hiển thị từng tính năng với trạng thái Đang dùng / Sẵn sàng / Không hỗ trợ và lý do", () => {
    const features: VmFeatureView[] = [
      { name: "guestd", supported: true, active: true },
      { name: "memory_grow", supported: true, active: false, limitation: "Chưa mở" },
      {
        name: "memory_shrink",
        supported: false,
        active: false,
        limitation: "Kernel guest chưa bật CONFIG_MEMORY_HOTREMOVE",
      },
    ];
    const markup = renderToStaticMarkup(<VmFeaturesList features={features} />);
    expect(markup).toContain('data-testid="vm-features"');
    expect(markup).toContain(vmText.featuresTitle);
    expect(markup).toContain(vmText.featureNames.guestd);
    expect(markup).toContain(vmText.featureStatusActive);
    expect(markup).toContain(vmText.featureNames.memory_grow);
    expect(markup).toContain(vmText.featureStatusReady);
    expect(markup).toContain("Chưa mở");
    expect(markup).toContain(vmText.featureNames.memory_shrink);
    expect(markup).toContain(vmText.featureStatusUnsupported);
    expect(markup).toContain("Kernel guest chưa bật CONFIG_MEMORY_HOTREMOVE");
    expect(markup).toContain('data-testid="vm-feature-guestd"');
  });

  it("không dựng gì khi chưa có dữ liệu tính năng", () => {
    expect(renderToStaticMarkup(<VmFeaturesList features={undefined} />)).toBe("");
    expect(renderToStaticMarkup(<VmFeaturesList features={[]} />)).toBe("");
  });
});

describe("vm/status, vm/list có features (host giả lập)", () => {
  it("vm/status luôn trả đủ 9 tính năng đúng thứ tự", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const session = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Agent VM",
      execution: "vm",
      vm: {
        processors: 4,
        ram_mib: 4096,
        ram_max_mib: 8192,
        scratch_gib: 8,
        root_workload: true,
        network: "default",
      },
    });
    const status = await host.call("vm/status", { session_id: session.session_id });
    expect(status.features?.map((feature) => feature.name)).toEqual([
      "guestd",
      "concurrent_exec",
      "memory_grow",
      "memory_shrink",
      "cpu_hotplug",
      "display",
      "gui_tools",
      "vsock",
      "root",
    ]);
    const guestd = status.features?.find((feature) => feature.name === "guestd");
    expect(guestd?.supported).toBe(false);
    expect(guestd?.limitation).toBe("Daemon guest chưa được bật trong bản này");
    const memoryShrink = status.features?.find((feature) => feature.name === "memory_shrink");
    expect(memoryShrink?.supported).toBe(false);
    expect(memoryShrink?.limitation).toContain("CONFIG_MEMORY_HOTREMOVE");
    const root = status.features?.find((feature) => feature.name === "root");
    expect(root?.supported).toBe(true);

    const listed = await host.call("vm/list", { workspace_id: workspace.workspace_id });
    expect(listed.sessions[0]?.status.features).toHaveLength(9);
  });

  it("phiên dùng chung bật GUI có gui_tools hỗ trợ khi template GUI sẵn sàng", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const session = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Shared VM GUI features",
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
    const before = await host.call("vm/status", { session_id: session.session_id });
    const guiBefore = before.features?.find((feature) => feature.name === "gui_tools");
    expect(guiBefore?.supported).toBe(false);
    expect(guiBefore?.limitation).toContain("vm/gui_template");

    await host.call("vm/gui_template", { build: true });
    await new Promise((resolve) => setTimeout(resolve, 80));
    const after = await host.call("vm/status", { session_id: session.session_id });
    const guiAfter = after.features?.find((feature) => feature.name === "gui_tools");
    expect(guiAfter?.supported).toBe(true);
    expect(guiAfter?.limitation).toBeUndefined();
  });
});
