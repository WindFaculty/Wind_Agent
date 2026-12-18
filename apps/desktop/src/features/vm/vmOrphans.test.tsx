import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createMockHost } from "../../ipc/mock";
import { VmOrphansPanel } from "./VmOrphansPanel";
import type { VmOrphansView } from "./useVmOrphans";
import { vmText } from "./vmText";

const SAMPLE: VmOrphansView = {
  orphans: [
    {
      kind: "process",
      session_id: "old-session",
      pid: 4242,
      path: "D:\\Root_Agent\\sessions\\old-session",
      reason: "Tiến trình OpenVMM không còn phiên sống",
      cleaned: false,
    },
    {
      kind: "session_dir",
      session_id: "dead-session",
      path: "D:\\Root_Agent\\sessions\\dead-session",
      bytes: 73_400_320,
      reason: "Thư mục phiên cũ hơn 10 phút",
      cleaned: false,
    },
    {
      kind: "temp_dir",
      path: "C:\\Temp\\windagent-vm-poc",
      bytes: 1_048_576,
      reason: "Thư mục tạm cũ hơn 1 giờ",
      cleaned: false,
    },
  ],
  freed_bytes: 0,
};

function render(overrides: Partial<Parameters<typeof VmOrphansPanel>[0]> = {}) {
  return renderToStaticMarkup(
    <VmOrphansPanel
      result={undefined}
      busy={false}
      error={undefined}
      confirming={false}
      onScan={() => {}}
      onAskClean={() => {}}
      onCancelClean={() => {}}
      onClean={() => {}}
      {...overrides}
    />,
  );
}

describe("VmOrphansPanel", () => {
  it("có nút Quét máy ảo mồ côi ở trạng thái ban đầu", () => {
    const markup = render();
    expect(markup).toContain('data-testid="vm-orphans"');
    expect(markup).toContain(vmText.orphansTitle);
    expect(markup).toContain(vmText.orphansScan);
    expect(markup).toContain('data-testid="vm-orphans-scan"');
  });

  it("hiển thị bảng kết quả loại, phiên, đường dẫn, dung lượng, lý do và nút Dọn", () => {
    const markup = render({ result: SAMPLE });
    expect(markup).toContain(vmText.orphansTableKind);
    expect(markup).toContain(vmText.orphansTableSession);
    expect(markup).toContain(vmText.orphansTablePath);
    expect(markup).toContain(vmText.orphansTableBytes);
    expect(markup).toContain(vmText.orphansTableReason);
    expect(markup).toContain(vmText.orphanKindProcess);
    expect(markup).toContain(vmText.orphanKindSessionDir);
    expect(markup).toContain(vmText.orphanKindTempDir);
    expect(markup).toContain("old-session");
    expect(markup).toContain("D:\\Root_Agent\\sessions\\dead-session");
    expect(markup).toContain("70.0 MiB");
    expect(markup).toContain("Tiến trình OpenVMM không còn phiên sống");
    expect(markup).toContain(vmText.orphansClean);
    expect(markup).not.toContain('data-testid="vm-orphans-confirm"');
  });

  it("hộp xác nhận liệt kê đúng các mục sẽ bị dừng/xóa", () => {
    const markup = render({ result: SAMPLE, confirming: true });
    expect(markup).toContain('data-testid="vm-orphans-confirm"');
    expect(markup).toContain(vmText.orphansConfirmTitle);
    expect(markup).toContain(vmText.orphansConfirmNote);
    expect(markup).toContain(vmText.orphansConfirmProcess("old-session", 4242));
    expect(markup).toContain(
      vmText.orphansConfirmPath("D:\\Root_Agent\\sessions\\dead-session"),
    );
    expect(markup).toContain(vmText.orphansConfirmPath("C:\\Temp\\windagent-vm-poc"));
    expect(markup).toContain(vmText.orphansConfirmApply);
    expect(markup).toContain(vmText.orphansConfirmCancel);
    expect(markup).not.toContain(">Dọn</button>");
  });

  it("hiển thị đã dọn và dung lượng giải phóng sau khi Dọn", () => {
    const cleaned: VmOrphansView = {
      orphans: SAMPLE.orphans.map((orphan) => ({ ...orphan, cleaned: true })),
      freed_bytes: 73_400_320 + 1_048_576,
    };
    const markup = render({ result: cleaned });
    expect(markup).toContain(vmText.orphansTableCleaned);
    expect(markup).toContain(vmText.orphansCleaned(3, "71.0 MiB"));
    expect(markup).not.toContain(">Dọn</button>");
  });

  it("hiện lỗi backend khi quét thất bại", () => {
    const markup = render({ error: "không đọc được bảng tiến trình" });
    expect(markup).toContain(vmText.orphansFailed);
    expect(markup).toContain("không đọc được bảng tiến trình");
  });
});

describe("vm/orphans (host giả lập)", () => {
  it("dry-run chỉ liệt kê; apply đánh dấu cleaned và cộng freed_bytes", async () => {
    const host = createMockHost();
    const dry = await host.call("vm/orphans", { apply: false });
    expect(dry.orphans).toHaveLength(3);
    expect(dry.orphans.every((orphan) => !orphan.cleaned)).toBe(true);
    expect(new Set(dry.orphans.map((orphan) => orphan.kind))).toEqual(
      new Set(["process", "session_dir", "temp_dir"]),
    );
    expect(dry.freed_bytes).toBe(0);

    const applied = await host.call("vm/orphans", { apply: true });
    expect(applied.orphans).toHaveLength(3);
    expect(applied.orphans.every((orphan) => orphan.cleaned)).toBe(true);
    expect(applied.freed_bytes).toBeGreaterThan(0);

    const after = await host.call("vm/orphans", {});
    expect(after.orphans).toHaveLength(0);
    expect(after.freed_bytes).toBe(0);
  });
});
