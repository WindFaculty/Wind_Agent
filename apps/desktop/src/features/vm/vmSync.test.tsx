import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { VmFileChange, VmSyncEntry } from "../../generated/protocol";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { VmSyncChangesList, VmSyncDiffPanel, VmSyncLogList, VmSyncView } from "./VmSyncView";
import {
  changeKindLabel,
  formatSyncDuration,
  formatSyncTime,
  sortVmChanges,
  syncDirectionLabel,
  syncTriggerLabel,
  unifiedDiff,
} from "./vmSync";
import { vmSyncText } from "./vmSyncText";

function at(hours: number, minutes: number, seconds: number): number {
  return new Date(2026, 0, 2, hours, minutes, seconds).getTime();
}

describe("nhãn và sắp xếp tệp đồng bộ", () => {
  it("nhãn loại thay đổi, hướng và lý do đồng bộ bằng tiếng Việt", () => {
    expect(changeKindLabel("added")).toBe("Thêm");
    expect(changeKindLabel("modified")).toBe("Sửa");
    expect(changeKindLabel("deleted")).toBe("Xóa");
    expect(syncDirectionLabel("host_to_vm")).toBe("Workspace → máy ảo");
    expect(syncDirectionLabel("vm_to_work")).toBe("Máy ảo → work");
    expect(syncDirectionLabel("import")).toBe("Nhập");
    expect(syncDirectionLabel("export")).toBe("Xuất");
    expect(syncDirectionLabel("resolve")).toBe("Giải xung đột");
    expect(syncTriggerLabel("exec")).toBe("Lệnh");
    expect(syncTriggerLabel("turn_start")).toBe("Đầu lượt");
    expect(syncTriggerLabel("turn_end")).toBe("Cuối lượt");
    expect(syncTriggerLabel("user")).toBe("Người dùng");
  });

  it("sắp danh sách thay đổi theo đường dẫn và không đổi mảng gốc", () => {
    const files: VmFileChange[] = [
      { path: "src/z.ts", change: "modified", conflict: false },
      { path: "a.ts", change: "added", conflict: false, guest_size: 10 },
      { path: "src/a.ts", change: "deleted", conflict: false },
    ];
    expect(sortVmChanges(files).map((file) => file.path)).toEqual([
      "a.ts",
      "src/a.ts",
      "src/z.ts",
    ]);
    expect(files.map((file) => file.path)).toEqual(["src/z.ts", "a.ts", "src/a.ts"]);
  });

  it("định dạng giờ và thời lượng", () => {
    expect(formatSyncTime(at(9, 5, 3))).toBe("09:05:03");
    expect(formatSyncTime(Number.NaN)).toBe("--:--:--");
    expect(formatSyncDuration(42)).toBe("42 ms");
    expect(formatSyncDuration(1500)).toBe("1.5 s");
  });
});

describe("unifiedDiff", () => {
  it("tệp lớn: gộp đoạn không đổi để thay đổi ở cuối tệp vẫn hiện dù có giới hạn dòng", () => {
    const same = Array.from({ length: 5000 }, (_, index) => `line ${index}`);
    const before = [...same, "old tail"].join("\n");
    const after = [...same, "new tail"].join("\n");
    const diff = unifiedDiff(before, after, 4000);
    expect(diff.truncated).toBe(false);
    expect(diff.lines[0]).toEqual({ kind: "skip", text: "", skipped: 4997 });
    expect(diff.lines.slice(1, 4).map((line) => line.kind)).toEqual(["context", "context", "context"]);
    expect(diff.lines.slice(-2)).toEqual([
      { kind: "del", text: "old tail" },
      { kind: "add", text: "new tail" },
    ]);
    expect(vmSyncText.diffSkipped(4997)).toContain("4997");
  });

  it("gộp đoạn không đổi dài ở giữa, giữ 3 dòng ngữ cảnh mỗi phía", () => {
    const middle = Array.from({ length: 20 }, (_, index) => `m${index}`);
    const diff = unifiedDiff(["a", ...middle, "b"].join("\n"), ["A", ...middle, "B"].join("\n"));
    expect(diff.lines.map((line) => line.kind)).toEqual([
      "del", "add", "context", "context", "context", "skip", "context", "context", "context", "del", "add",
    ]);
    expect(diff.lines[5]?.skipped).toBe(14);
  });

  it("thêm, sửa, xóa và giữ dòng ngữ cảnh", () => {
    const diff = unifiedDiff("a\nb\nc\n", "a\nB\nc\nd\n");
    expect(diff.lines).toEqual([
      { kind: "context", text: "a" },
      { kind: "del", text: "b" },
      { kind: "add", text: "B" },
      { kind: "context", text: "c" },
      { kind: "add", text: "d" },
    ]);
    expect(diff.added).toBe(2);
    expect(diff.removed).toBe(1);
    expect(diff.truncated).toBe(false);
  });

  it("tệp mới chỉ toàn dòng thêm, tệp xóa chỉ toàn dòng bỏ", () => {
    expect(unifiedDiff("", "x\ny\n").lines).toEqual([
      { kind: "add", text: "x" },
      { kind: "add", text: "y" },
    ]);
    expect(unifiedDiff("x\ny\n", "").lines).toEqual([
      { kind: "del", text: "x" },
      { kind: "del", text: "y" },
    ]);
    expect(unifiedDiff("same\nline\n", "same\nline\n").lines).toEqual([
      { kind: "context", text: "same" },
      { kind: "context", text: "line" },
    ]);
  });

  it("cắt bớt khi vượt số dòng tối đa", () => {
    const oldText = Array.from({ length: 10 }, (_, index) => `old-${index}`).join("\n");
    const newText = Array.from({ length: 10 }, (_, index) => `new-${index}`).join("\n");
    const diff = unifiedDiff(oldText, newText, 3);
    expect(diff.truncated).toBe(true);
    expect(diff.lines.length).toBe(3);
    expect(diff.added).toBe(10);
    expect(diff.removed).toBe(10);
  });
});

describe("render tab Tệp đồng bộ", () => {
  const files: VmFileChange[] = [
    { path: "src/sync.ts", change: "modified", conflict: true, guest_size: 2048 },
    { path: "gone.ts", change: "deleted", conflict: false },
    { path: "new.ts", change: "added", conflict: false, guest_size: 512 },
  ];

  it("danh sách tệp hiện huy hiệu, đường dẫn, dấu xung đột và kích thước", () => {
    const markup = renderToStaticMarkup(
      <VmSyncChangesList files={files} selectedPath="src/sync.ts" onSelect={() => {}} />,
    );
    expect(markup).toContain("src/sync.ts");
    expect(markup).toContain("gone.ts");
    expect(markup).toContain("new.ts");
    expect(markup).toContain(vmSyncText.kindModified);
    expect(markup).toContain(vmSyncText.kindDeleted);
    expect(markup).toContain(vmSyncText.kindAdded);
    expect(markup).toContain(vmSyncText.conflict);
    expect(markup).toContain("2.0 KiB");
    expect(markup).toContain("512 B");
    expect(markup).toContain("is-selected");
  });

  it("panel diff hiện dòng thêm/bỏ, tệp mới, tệp xóa", () => {
    const modified = renderToStaticMarkup(
      <VmSyncDiffPanel
        path="src/sync.ts"
        loading={false}
        diff={{
          path: "src/sync.ts",
          host_text: "a\nb\n",
          guest_text: "a\nc\n",
          binary: false,
          too_large: false,
        }}
      />,
    );
    expect(modified).toContain("vm-sync-diff-add");
    expect(modified).toContain("vm-sync-diff-del");
    expect(modified).toContain(vmSyncText.modifiedFile);

    const added = renderToStaticMarkup(
      <VmSyncDiffPanel
        path="new.ts"
        loading={false}
        diff={{ path: "new.ts", guest_text: "hello\n", binary: false, too_large: false }}
      />,
    );
    expect(added).toContain(vmSyncText.addedFile);
    expect(added).toContain("vm-sync-diff-add");

    const deleted = renderToStaticMarkup(
      <VmSyncDiffPanel
        path="gone.ts"
        loading={false}
        diff={{ path: "gone.ts", host_text: "bye\n", binary: false, too_large: false }}
      />,
    );
    expect(deleted).toContain(vmSyncText.deletedFile);
    expect(deleted).toContain("vm-sync-diff-del");
  });

  it("panel diff xử lý nhị phân, quá lớn, thiếu cả hai phía và lỗi", () => {
    const binary = renderToStaticMarkup(
      <VmSyncDiffPanel
        path="logo.png"
        loading={false}
        diff={{ path: "logo.png", binary: true, too_large: false }}
      />,
    );
    expect(binary).toContain(vmSyncText.binaryFile);

    const tooLarge = renderToStaticMarkup(
      <VmSyncDiffPanel
        path="big.txt"
        loading={false}
        diff={{ path: "big.txt", binary: false, too_large: true }}
      />,
    );
    expect(tooLarge).toContain("vm-sync-diff-too-large");
    expect(tooLarge).toContain("1 MiB");

    const missing = renderToStaticMarkup(
      <VmSyncDiffPanel
        path="missing.ts"
        loading={false}
        diff={{ path: "missing.ts", binary: false, too_large: false }}
      />,
    );
    expect(missing).toContain(vmSyncText.missingBoth);

    const failed = renderToStaticMarkup(
      <VmSyncDiffPanel path="x.ts" loading={false} error="lỗi đọc tệp" />,
    );
    expect(failed).toContain("lỗi đọc tệp");
  });

  it("nhật ký đồng bộ hiện giờ, hướng, lý do, số tệp, xung đột, thời lượng và lỗi", () => {
    const entries: VmSyncEntry[] = [
      {
        at_ms: at(9, 5, 3),
        direction: "host_to_vm",
        trigger: "turn_start",
        files_changed: 2,
        files_deleted: 0,
        conflicts: [],
        duration_ms: 42,
      },
      {
        at_ms: at(9, 6, 4),
        direction: "import",
        trigger: "user",
        files_changed: 1,
        files_deleted: 1,
        conflicts: ["src/sync.ts"],
        duration_ms: 1500,
        error: "lỗi mạng",
      },
    ];
    const markup = renderToStaticMarkup(<VmSyncLogList entries={entries} />);
    expect(markup).toContain("09:05:03");
    expect(markup).toContain(vmSyncText.dirHostToVm);
    expect(markup).toContain(vmSyncText.trigTurnStart);
    expect(markup).toContain(vmSyncText.dirImport);
    expect(markup).toContain(vmSyncText.logCounts(1, 1));
    expect(markup).toContain(vmSyncText.logConflict("src/sync.ts"));
    expect(markup).toContain(vmSyncText.logError("lỗi mạng"));
    expect(markup).toContain("is-error");
    expect(markup).toContain("42 ms");
    expect(markup).toContain("1.5 s");
  });

  it("view dựng đủ hai mục và nút nhập khi chưa tải xong", () => {
    const markup = renderToStaticMarkup(<VmSyncView sessionId="s1" />);
    expect(markup).toContain('data-testid="vm-sync"');
    expect(markup).toContain(vmSyncText.filesTitle(0));
    expect(markup).toContain(vmSyncText.importButton);
    expect(markup).toContain(vmSyncText.logTitle);
    expect(markup).toContain(vmSyncText.changesHint);
  });
});

describe("vm/changes, vm/diff, vm/sync_log (host giả lập)", () => {
  it("trả dữ liệu tất định có xung đột, tệp xóa, diff và nhật ký hỗn hợp", async () => {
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

    const changes = await host.call("vm/changes", { session_id: session.session_id });
    expect(changes.files.map((file) => file.path)).toEqual([
      "assets/logo.png",
      "src/sync.ts",
      "src/util.ts",
      "tests/old.test.ts",
    ]);
    expect(changes.files.some((file) => file.conflict)).toBe(true);
    expect(changes.files.some((file) => file.change === "deleted")).toBe(true);

    const diff = await host.call("vm/diff", {
      session_id: session.session_id,
      path: "src/sync.ts",
    });
    expect(diff.host_text).toContain("queue.drain");
    expect(diff.guest_text).toContain("filter");
    expect(diff.binary).toBe(false);
    const binary = await host.call("vm/diff", {
      session_id: session.session_id,
      path: "assets/logo.png",
    });
    expect(binary.binary).toBe(true);

    const log = await host.call("vm/sync_log", { session_id: session.session_id, limit: 100 });
    expect(log.entries.length).toBe(12);
    expect(new Set(log.entries.map((entry) => entry.direction)).size).toBeGreaterThan(2);
    expect(log.entries.some((entry) => entry.error)).toBe(true);
    const limited = await host.call("vm/sync_log", {
      session_id: session.session_id,
      limit: 5,
    });
    expect(limited.entries.length).toBe(5);
  });
});
