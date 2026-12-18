import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { VmGuiTemplateField, guiTemplateStatusText } from "./VmGuiTemplateField";
import { defaultVmSessionChoice } from "./VmSessionFields";
import { vmText } from "./vmText";

function wait(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

describe("VmGuiTemplateField", () => {
  it("hiện ô chọn GUI và cảnh báo khi chọn GUI mà template chưa sẵn sàng", () => {
    const markup = renderToStaticMarkup(
      <VmGuiTemplateField
        gui
        onGuiChange={() => {}}
        template={{ state: "missing" }}
        onBuild={() => {}}
      />,
    );
    expect(markup).toContain(vmText.guiEnabled);
    expect(markup).toContain(vmText.guiTemplateTitle);
    expect(markup).toContain(vmText.guiTemplateMissing);
    expect(markup).toContain(vmText.guiTemplateBuild);
    expect(markup).toContain(vmText.guiSessionWarning);
    expect(markup).toContain('data-testid="vm-gui-enabled"');
    expect(markup).toContain("checked");
  });

  it("không cảnh báo khi template sẵn sàng và hiện phiên bản, dung lượng", () => {
    const markup = renderToStaticMarkup(
      <VmGuiTemplateField
        gui
        onGuiChange={() => {}}
        template={{
          state: "ready",
          version: "gui-1+cua-driver-0.76.7",
          size_bytes: 16 * 1024 * 1024 * 1024,
        }}
        onBuild={() => {}}
      />,
    );
    expect(markup).toContain(
      vmText.guiTemplateReady("gui-1+cua-driver-0.76.7", "16.0 GiB"),
    );
    expect(markup).not.toContain(vmText.guiSessionWarning);
  });

  it("hiện tiến độ khi đang build, lỗi khi thất bại và vô hiệu hoá nút build", () => {
    expect(
      guiTemplateStatusText({ state: "building", message: "cài gói X11" }),
    ).toBe(vmText.guiTemplateBuilding("cài gói X11"));
    const buildingMarkup = renderToStaticMarkup(
      <VmGuiTemplateField
        gui={false}
        onGuiChange={() => {}}
        template={{ state: "building", message: "cài gói X11" }}
        onBuild={() => {}}
      />,
    );
    expect(buildingMarkup).toContain("cài gói X11");
    expect(buildingMarkup).toContain("disabled");

    const failedMarkup = renderToStaticMarkup(
      <VmGuiTemplateField
        gui={false}
        onGuiChange={() => {}}
        template={{ state: "failed", message: "thiếu thư viện" }}
        onBuild={() => {}}
      />,
    );
    expect(failedMarkup).toContain(vmText.guiTemplateFailed("thiếu thư viện"));
  });

  it("mặc định tắt GUI trong lựa chọn phiên", () => {
    expect(defaultVmSessionChoice.gui).toBe(false);
  });
});

describe("vm/gui_template (host giả lập)", () => {
  it("mô phỏng Missing → Building → Ready", async () => {
    const host = createMockHost();
    const missing = await host.call("vm/gui_template", { build: false });
    expect(missing.state).toBe("missing");
    expect(missing.version).toBeUndefined();

    const building = await host.call("vm/gui_template", { build: true });
    expect(building.state).toBe("building");
    expect(building.message).toBeDefined();

    // Gọi build lần nữa khi đang build vẫn là building (không tải chồng).
    const again = await host.call("vm/gui_template", { build: true });
    expect(again.state).toBe("building");

    await wait(80);
    const ready = await host.call("vm/gui_template", { build: false });
    expect(ready.state).toBe("ready");
    expect(ready.version).toBe("gui-1+cua-driver-0.76.7");
    expect(ready.size_bytes).toBe(16 * 1024 * 1024 * 1024);
    expect(ready.path).toBeDefined();
  });

  it("mock lưu gui trong VmSettings khi tạo phiên máy ảo", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const session = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: { provider_id: "mock", model_id: "mock-model" },
      title: "Agent GUI",
      execution: "vm",
      vm: {
        processors: 2,
        ram_mib: 4096,
        scratch_gib: 8,
        gui: true,
      },
    });
    expect(session.session_id).toBeDefined();
    const status = await host.call("vm/status", { session_id: session.session_id });
    expect(status.session_id).toBe(session.session_id);
  });
});
