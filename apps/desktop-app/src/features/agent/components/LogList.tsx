import { cx } from "../../../shared/lib/cx";
import { EmptyState, toneText } from "../../../shared/ui";
import type { LogEntry, LogLevel } from "../../../shared/types/agent";
import type { ToneName } from "../../../shared/types/common";
import { formatClock } from "../format";

const LEVEL_TONE: Record<LogLevel, ToneName> = {
  debug: "neutral",
  info: "info",
  warn: "warn",
  error: "bad",
};

export function LogList({ logs }: { logs: LogEntry[] }) {
  if (logs.length === 0) {
    return <EmptyState icon="terminal" title="No log lines" description="Runtime log entries for this session appear here." />;
  }
  return (
    <div className="flex flex-col font-mono text-[11px]">
      {logs.map((entry) => (
        <div key={entry.seq} className="flex items-start gap-2 border-b border-line/50 px-1 py-1 last:border-b-0">
          <span className="w-9 shrink-0 text-subtle">{formatClock(entry.at)}</span>
          <span className={cx("w-10 shrink-0 font-semibold uppercase", toneText(LEVEL_TONE[entry.level]))}>{entry.level}</span>
          <span className="w-20 shrink-0 truncate text-muted">{entry.source}</span>
          <span className="min-w-0 flex-1 text-text">{entry.message}</span>
        </div>
      ))}
    </div>
  );
}
