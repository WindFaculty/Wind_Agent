import type { VmProcess } from "../../generated/protocol";
import type { SessionRecord } from "../../state/sessionStore";

/** Định dạng thời gian đã trôi qua cho UI: "12 s", "1 ph 05 s", "2 h 03 ph 05 s". */
export function formatDurationSeconds(totalSeconds: number): string {
  const total = Math.max(0, Math.floor(totalSeconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const pad = (value: number) => (value < 10 ? `0${value}` : String(value));
  if (hours > 0) return `${hours} h ${pad(minutes)} ph ${pad(seconds)} s`;
  if (minutes > 0) return `${minutes} ph ${pad(seconds)} s`;
  return `${seconds} s`;
}

/** Thời gian lệnh đã chạy tính từ `startedMs`. */
export function formatElapsed(startedMs: number, now = Date.now()): string {
  return formatDurationSeconds((now - startedMs) / 1000);
}

function cpuPercent(entry: VmProcess): number {
  return Number(entry.cpu_percent_x100 ?? 0) / 100;
}

/** Sắp tiến trình theo CPU giảm dần; hoà thì PID tăng dần. */
export function sortProcesses(processes: readonly VmProcess[]): VmProcess[] {
  return [...processes].sort(
    (left, right) =>
      cpuPercent(right) - cpuPercent(left) || Number(left.pid) - Number(right.pid),
  );
}

/** Lọc tiến trình theo PID, người dùng hoặc lệnh (không phân biệt hoa thường). */
export function filterProcesses(processes: readonly VmProcess[], query: string): VmProcess[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [...processes];
  return processes.filter((entry) =>
    [String(entry.pid), entry.user ?? "", entry.command].some((value) =>
      value.toLowerCase().includes(needle),
    ),
  );
}

export function selectProcesses(processes: readonly VmProcess[], query: string): VmProcess[] {
  return sortProcesses(filterProcesses(processes, query));
}

/** Lấy `max` dòng không rỗng cuối cùng của output trực tiếp. */
export function lastLines(text: string | undefined, max = 2): string | undefined {
  if (!text) return undefined;
  const lines = text.split(/\r?\n/).filter((line) => line.trim().length > 0);
  if (lines.length === 0) return undefined;
  return lines.slice(-max).join("\n");
}

/** Tìm output trực tiếp của một tool call trong bản ghi phiên. */
export function toolOutputForCall(
  record: SessionRecord | undefined,
  toolCallId: string | undefined,
): string | undefined {
  if (!record || !toolCallId) return undefined;
  for (const item of Object.values(record.items)) {
    if (item.kind === "tool" && item.tool?.toolCallId === toolCallId) {
      return item.tool.outputPreview;
    }
  }
  return undefined;
}
