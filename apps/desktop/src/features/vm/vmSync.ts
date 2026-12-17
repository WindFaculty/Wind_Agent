// Hàm thuần cho tab "Tệp đồng bộ" (G6 V6-C): nhãn, sắp xếp và diff theo dòng.
import type {
  VmFileChange,
  VmFileChangeKind,
  VmSyncDirection,
  VmSyncTrigger,
} from "../../generated/protocol";
import { vmSyncText } from "./vmSyncText";

const CHANGE_LABEL: Record<VmFileChangeKind, string> = {
  added: vmSyncText.kindAdded,
  modified: vmSyncText.kindModified,
  deleted: vmSyncText.kindDeleted,
};

export function changeKindLabel(kind: VmFileChangeKind): string {
  return CHANGE_LABEL[kind] ?? kind;
}

const DIRECTION_LABEL: Record<VmSyncDirection, string> = {
  host_to_vm: vmSyncText.dirHostToVm,
  vm_to_work: vmSyncText.dirVmToWork,
  import: vmSyncText.dirImport,
  export: vmSyncText.dirExport,
  resolve: vmSyncText.dirResolve,
};

export function syncDirectionLabel(direction: VmSyncDirection): string {
  return DIRECTION_LABEL[direction] ?? direction;
}

const TRIGGER_LABEL: Record<VmSyncTrigger, string> = {
  exec: vmSyncText.trigExec,
  turn_start: vmSyncText.trigTurnStart,
  turn_end: vmSyncText.trigTurnEnd,
  user: vmSyncText.trigUser,
};

export function syncTriggerLabel(trigger: VmSyncTrigger): string {
  return TRIGGER_LABEL[trigger] ?? trigger;
}

/** Sắp danh sách thay đổi theo đường dẫn (so sánh codepoint cho ổn định). */
export function sortVmChanges(files: VmFileChange[]): VmFileChange[] {
  return [...files].sort((left, right) => {
    if (left.path < right.path) return -1;
    if (left.path > right.path) return 1;
    return 0;
  });
}

/** Giờ địa phương dạng HH:MM:SS. */
export function formatSyncTime(atMs: number): string {
  const date = new Date(Number(atMs));
  if (Number.isNaN(date.getTime())) return "--:--:--";
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

export function formatSyncDuration(ms: number): string {
  const rounded = Math.max(0, Math.round(Number(ms) || 0));
  if (rounded < 1000) return `${rounded} ms`;
  return `${(rounded / 1000).toFixed(1)} s`;
}

export type DiffLineKind = "context" | "add" | "del" | "skip";

export interface DiffLine {
  kind: DiffLineKind;
  text: string;
  /** Với `skip`: số dòng không đổi được gộp lại. */
  skipped?: number;
}

export interface UnifiedDiff {
  lines: DiffLine[];
  truncated: boolean;
  added: number;
  removed: number;
}

export const DIFF_MAX_LINES = 4000;
const LCS_CELL_LIMIT = 4_000_000;

export function diffLinePrefix(kind: DiffLineKind): string {
  if (kind === "add") return "+";
  if (kind === "del") return "-";
  if (kind === "skip") return "";
  return " ";
}

/** Số dòng ngữ cảnh giữ quanh mỗi thay đổi khi gộp đoạn không đổi dài. */
export const DIFF_CONTEXT_LINES = 3;

/**
 * Gộp các đoạn dòng không đổi dài thành một dòng `skip`, chỉ giữ
 * `DIFF_CONTEXT_LINES` dòng quanh mỗi thay đổi — để giới hạn số dòng không
 * cắt mất chính phần thay đổi của tệp lớn. Không có thay đổi thì giữ nguyên.
 */
export function collapseContext(ops: DiffLine[], context = DIFF_CONTEXT_LINES): DiffLine[] {
  if (!ops.some((line) => line.kind !== "context")) return ops;
  const out: DiffLine[] = [];
  let i = 0;
  while (i < ops.length) {
    if (ops[i]?.kind !== "context") {
      out.push(ops[i] as DiffLine);
      i += 1;
      continue;
    }
    let j = i;
    while (j < ops.length && ops[j]?.kind === "context") j += 1;
    const keepHead = i === 0 ? 0 : context;
    const keepTail = j === ops.length ? 0 : context;
    const run = j - i;
    if (run > keepHead + keepTail + 1) {
      out.push(...ops.slice(i, i + keepHead));
      const skipped = run - keepHead - keepTail;
      out.push({ kind: "skip", text: "", skipped });
      out.push(...ops.slice(j - keepTail, j));
    } else {
      out.push(...ops.slice(i, j));
    }
    i = j;
  }
  return out;
}

function splitLines(text: string): string[] {
  if (text.length === 0) return [];
  const lines = text.split(/\r?\n/);
  if (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
  return lines;
}

/** Diff theo dòng (LCS sau khi cắt tiền tố/hậu tố chung), giới hạn số dòng. */
export function unifiedDiff(
  oldText: string,
  newText: string,
  maxLines = DIFF_MAX_LINES,
): UnifiedDiff {
  const oldLines = splitLines(oldText);
  const newLines = splitLines(newText);
  let prefix = 0;
  while (
    prefix < oldLines.length &&
    prefix < newLines.length &&
    oldLines[prefix] === newLines[prefix]
  ) {
    prefix += 1;
  }
  let suffix = 0;
  while (
    suffix < oldLines.length - prefix &&
    suffix < newLines.length - prefix &&
    oldLines[oldLines.length - 1 - suffix] === newLines[newLines.length - 1 - suffix]
  ) {
    suffix += 1;
  }
  const oldMid = oldLines.slice(prefix, oldLines.length - suffix);
  const newMid = newLines.slice(prefix, newLines.length - suffix);
  const ops: DiffLine[] = [];
  for (let i = 0; i < prefix; i += 1) {
    ops.push({ kind: "context", text: oldLines[i] ?? "" });
  }
  if (oldMid.length === 0) {
    for (const line of newMid) ops.push({ kind: "add", text: line });
  } else if (newMid.length === 0) {
    for (const line of oldMid) ops.push({ kind: "del", text: line });
  } else if (oldMid.length * newMid.length > LCS_CELL_LIMIT) {
    // shortcut: phần giữa quá lớn cho bảng LCS, hiển thị thay cả khối; nâng lên Myers nếu cần.
    for (const line of oldMid) ops.push({ kind: "del", text: line });
    for (const line of newMid) ops.push({ kind: "add", text: line });
  } else {
    const rows = oldMid.length;
    const cols = newMid.length;
    const stride = cols + 1;
    const dp = new Uint32Array((rows + 1) * stride);
    for (let i = rows - 1; i >= 0; i -= 1) {
      for (let j = cols - 1; j >= 0; j -= 1) {
        dp[i * stride + j] =
          oldMid[i] === newMid[j]
            ? (dp[(i + 1) * stride + (j + 1)] ?? 0) + 1
            : Math.max(dp[(i + 1) * stride + j] ?? 0, dp[i * stride + (j + 1)] ?? 0);
      }
    }
    let i = 0;
    let j = 0;
    while (i < rows && j < cols) {
      if (oldMid[i] === newMid[j]) {
        ops.push({ kind: "context", text: oldMid[i] ?? "" });
        i += 1;
        j += 1;
      } else if ((dp[(i + 1) * stride + j] ?? 0) >= (dp[i * stride + (j + 1)] ?? 0)) {
        ops.push({ kind: "del", text: oldMid[i] ?? "" });
        i += 1;
      } else {
        ops.push({ kind: "add", text: newMid[j] ?? "" });
        j += 1;
      }
    }
    while (i < rows) {
      ops.push({ kind: "del", text: oldMid[i] ?? "" });
      i += 1;
    }
    while (j < cols) {
      ops.push({ kind: "add", text: newMid[j] ?? "" });
      j += 1;
    }
  }
  for (let k = oldLines.length - suffix; k < oldLines.length; k += 1) {
    ops.push({ kind: "context", text: oldLines[k] ?? "" });
  }
  let added = 0;
  let removed = 0;
  for (const line of ops) {
    if (line.kind === "add") added += 1;
    else if (line.kind === "del") removed += 1;
  }
  const limit = Math.max(1, Math.floor(maxLines));
  const shown = collapseContext(ops);
  const truncated = shown.length > limit;
  return {
    lines: truncated ? shown.slice(0, limit) : shown,
    truncated,
    added,
    removed,
  };
}
