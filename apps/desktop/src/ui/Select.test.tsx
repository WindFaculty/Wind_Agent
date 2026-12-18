import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import {
  Select,
  computeMenuPosition,
  filterSelectItems,
  findBoundaryEnabledIndex,
  findNextEnabledIndex,
  findTypeaheadIndex,
  flattenSelectItems,
  normalizeSearchText,
  type SelectItem,
  type SelectOption,
} from "./Select";

const runOptions: SelectOption[] = [
  { value: "", label: "Mọi trạng thái" },
  { value: "queued", label: "Xếp hàng", tone: "muted" },
  { value: "running", label: "Đang chạy", tone: "accent" },
  { value: "needs_approval", label: "Cần duyệt", tone: "warn", disabled: true },
  { value: "done", label: "Xong", tone: "success" },
  { value: "failed", label: "Lỗi", tone: "danger" },
];

const groupedItems: SelectItem[] = [
  { value: "open:a", label: "WindAgent" },
  {
    label: "Gần đây",
    options: [
      { value: "recent:b", label: "Dự án cũ", description: "D:/old" },
      { value: "recent:c", label: "Thử nghiệm", badge: "Mới" },
    ],
  },
  { value: "__open__", label: "Mở thư mục…", dividerBefore: true },
];

describe("Select helpers", () => {
  test("flattenSelectItems preserves order across standalone options and groups", () => {
    const flat = flattenSelectItems(groupedItems);
    expect(flat.map((item) => item.value)).toEqual([
      "open:a",
      "recent:b",
      "recent:c",
      "__open__",
    ]);
  });

  test("normalizeSearchText folds Vietnamese diacritics and đ/Đ", () => {
    expect(normalizeSearchText("Đang chạy")).toBe("dang chay");
    expect(normalizeSearchText("Bị gián đoạn")).toBe("bi gian doan");
    expect(normalizeSearchText("  Xếp hàng  ")).toBe("xep hang");
  });

  test("filterSelectItems matches labels, descriptions, badges, and group headers", () => {
    expect(flattenSelectItems(filterSelectItems(groupedItems, "du an")).map((o) => o.value)).toEqual([
      "recent:b",
    ]);
    expect(flattenSelectItems(filterSelectItems(groupedItems, "D:/old")).map((o) => o.value)).toEqual([
      "recent:b",
    ]);
    expect(flattenSelectItems(filterSelectItems(groupedItems, "moi")).map((o) => o.value)).toEqual([
      "recent:c",
    ]);
    expect(flattenSelectItems(filterSelectItems(groupedItems, "gan day")).map((o) => o.value)).toEqual([
      "recent:b",
      "recent:c",
    ]);
  });

  test("findNextEnabledIndex skips disabled options and wraps around", () => {
    // Index 3 ("needs_approval") is disabled, so moving down from 2 jumps to 4.
    expect(findNextEnabledIndex(runOptions, 2, 1)).toBe(4);
    expect(findNextEnabledIndex(runOptions, 4, -1)).toBe(2);
    expect(findNextEnabledIndex(runOptions, 5, 1)).toBe(0);
    expect(findNextEnabledIndex(runOptions, 0, -1)).toBe(5);
    expect(findNextEnabledIndex([], 0, 1)).toBe(-1);
  });

  test("findBoundaryEnabledIndex returns first and last non-disabled options", () => {
    const edgeDisabled: SelectOption[] = [
      { value: "a", label: "A", disabled: true },
      { value: "b", label: "B" },
      { value: "c", label: "C" },
      { value: "d", label: "D", disabled: true },
    ];
    expect(findBoundaryEnabledIndex(edgeDisabled, "first")).toBe(1);
    expect(findBoundaryEnabledIndex(edgeDisabled, "last")).toBe(2);
  });

  test("findTypeaheadIndex finds Vietnamese options without accents and skips disabled ones", () => {
    expect(findTypeaheadIndex(runOptions, "dang", 0)).toBe(2);
    // "can" matches disabled "Cần duyệt" so it should not be selected.
    expect(findTypeaheadIndex(runOptions, "can", 0)).toBe(-1);
    expect(findTypeaheadIndex(runOptions, "loi", 0)).toBe(5);
  });

  test("computeMenuPosition flips upward when space below is tight", () => {
    const down = computeMenuPosition(
      { top: 100, bottom: 136, left: 20, right: 240, width: 220 },
      1280,
      800,
    );
    expect(down.placement).toBe("bottom");
    expect(down.top).toBe(142);
    expect(down.minWidth).toBe(220);

    const up = computeMenuPosition(
      { top: 680, bottom: 716, left: 20, right: 240, width: 220 },
      1280,
      760,
    );
    expect(up.placement).toBe("top");
    expect(up.bottom).toBe(86);
    expect(up.top).toBeUndefined();
  });

  test("computeMenuPosition clamps left edge within viewport bounds and respects end alignment", () => {
    const clampedRight = computeMenuPosition(
      { top: 40, bottom: 72, left: 1200, right: 1270, width: 70 },
      1280,
      720,
      "start",
    );
    expect(clampedRight.left).toBe(1280 - 136 - 8);

    const endAligned = computeMenuPosition(
      { top: 40, bottom: 72, left: 1200, right: 1270, width: 70 },
      1280,
      720,
      "end",
    );
    expect(endAligned.left).toBe(1270 - 136);
  });
});

describe("Select rendering", () => {
  test("renders accessible combobox button with selected label, tone dot, and ARIA attributes", () => {
    const html = renderToStaticMarkup(
      <Select
        id="run-filter"
        aria-label="Lọc theo trạng thái"
        data-testid="state-filter"
        value="running"
        options={runOptions}
        onChange={() => {}}
      />,
    );
    expect(html).toContain('id="run-filter"');
    expect(html).toContain('role="combobox"');
    expect(html).toContain('aria-haspopup="listbox"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('aria-label="Lọc theo trạng thái"');
    expect(html).toContain('data-testid="state-filter"');
    expect(html).toContain('data-value="running"');
    expect(html).toContain('data-tone="accent"');
    expect(html).toContain(">Đang chạy</span>");
  });

  test("renders placeholder, disabled, size, and ghost variant classes cleanly", () => {
    const html = renderToStaticMarkup(
      <Select
        value=""
        placeholder="Chọn một mục"
        disabled
        size="sm"
        variant="ghost"
        aria-invalid
        options={[{ value: "a", label: "Mục A" }]}
        onChange={() => {}}
      />,
    );
    expect(html).toContain("ui-select-sm");
    expect(html).toContain("ui-select-ghost");
    expect(html).toContain("is-placeholder");
    expect(html).toContain('aria-invalid="true"');
    expect(html).toContain("disabled");
    expect(html).toContain(">Chọn một mục</span>");
  });
});
