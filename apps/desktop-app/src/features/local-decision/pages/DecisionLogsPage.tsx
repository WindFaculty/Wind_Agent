import { useEffect, useMemo, useRef, useState } from "react";
import { useDesktopEvents, useDesktopQuery } from "../../../shared/ipc/client";
import type { DesktopEvent } from "../../../shared/types/events";
import type { DecisionLogEntry } from "../../../shared/types/localDecision";
import { AsyncBoundary, Badge, Card, EmptyState, PageHeader, Select, Skeleton, Switch } from "../../../shared/ui";
import { LEVEL_OPTIONS, logLevelTone, since } from "../format";

const LOG_EVENTS = [
  "decision.request",
  "decision.result",
  "decision.fallback",
  "decision.runtime.updated",
  "decision.performance.updated",
] as const;

type DecisionLogEvent =
  | DesktopEvent<"decision.request">
  | DesktopEvent<"decision.result">
  | DesktopEvent<"decision.fallback">
  | DesktopEvent<"decision.runtime.updated">
  | DesktopEvent<"decision.performance.updated">;

/** Synthetic log line for an event that has no dedicated log channel. */
function syntheticLog(event: DecisionLogEvent, seq: number): DecisionLogEntry {
  const at = event.at;
  switch (event.name) {
    case "decision.request":
      return { seq, at, level: "debug", message: `decision requested: ${event.payload.record.kind} (${event.payload.record.id})` };
    case "decision.result":
      return {
        seq,
        at,
        level: "info",
        message: `decision ${event.payload.record.result}: ${event.payload.record.kind} (${event.payload.record.id}) in ${Math.round(event.payload.record.latencyMs)} ms`,
      };
    case "decision.fallback":
      return {
        seq,
        at,
        level: "warn",
        message: `fallback (${event.payload.record.id}): ${event.payload.record.fallbackReason ?? "local model handed off"}`,
      };
    case "decision.runtime.updated":
      return {
        seq,
        at,
        level: event.payload.runtime.status === "error" ? "error" : "info",
        message: `runtime ${event.payload.runtime.status}${event.payload.runtime.loadedModel ? ` · ${event.payload.runtime.loadedModel}` : ""}`,
      };
    case "decision.performance.updated": {
      const metrics = event.payload.metrics;
      return {
        seq,
        at,
        level: "debug",
        message: `metrics updated: p50 ${metrics.decisionLatencyP50Ms ?? "unknown"} ms · decode ${metrics.decodeTps ?? "unknown"} tok/s`,
      };
    }
  }
}

/**
 * Decision log tail. `decision.*` events carry no log payload, so each event
 * is mapped to a synthetic line locally; the fixture log stays authoritative
 * for history.
 */
export function DecisionLogsPage() {
  const [level, setLevel] = useState("");
  const [follow, setFollow] = useState(true);
  const [live, setLive] = useState<DecisionLogEntry[]>([]);
  const seqRef = useRef(1_000_000);
  const scrollRef = useRef<HTMLDivElement>(null);

  const query = useDesktopQuery("decision_logs_list", { query: { limit: 200 } });

  useDesktopEvents(LOG_EVENTS, (event) => {
    const entry = syntheticLog(event as DecisionLogEvent, seqRef.current);
    seqRef.current += 1;
    setLive((current) => [...current, entry]);
  });

  const entries = useMemo(() => {
    const merged = [...(query.data ?? []), ...live].sort((a, b) => a.seq - b.seq);
    return level ? merged.filter((entry) => entry.level === level) : merged;
  }, [query.data, live, level]);

  useEffect(() => {
    if (!follow) return;
    const element = scrollRef.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [entries.length, follow]);

  return (
    <>
      <PageHeader title="Logs" description="Runtime and decision log tail, newest at the bottom." />

      <Card dense>
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          <Select id="log-level" label="Level" options={LEVEL_OPTIONS} value={level} onChange={(event) => setLevel(event.target.value)} />
          <div className="flex items-end gap-2 pb-1">
            <Switch checked={follow} onChange={setFollow} label="Auto-follow" />
            <span className="text-xs text-muted">Auto-follow newest</span>
          </div>
        </div>
      </Card>

      <AsyncBoundary query={query} skeleton={<Skeleton variant="text" count={8} />}>
        {() =>
          entries.length === 0 ? (
            <EmptyState
              icon="list"
              title="No log entries"
              description="The runtime has not written a decision log line yet."
            />
          ) : (
            <div ref={scrollRef} className="max-h-[560px] overflow-y-auto rounded-md border border-line bg-surface-1">
              {entries.map((entry) => (
                <div
                  key={entry.seq}
                  className="flex items-start gap-2 border-b border-line/60 px-2.5 py-1.5 font-mono text-[11px] last:border-b-0"
                >
                  <span className="w-14 shrink-0 text-right text-subtle">#{entry.seq}</span>
                  <span className="w-20 shrink-0 text-muted">{since(entry.at)}</span>
                  <Badge tone={logLevelTone(entry.level)} className="shrink-0">
                    {entry.level}
                  </Badge>
                  <span className="min-w-0 flex-1 break-words text-text">{entry.message}</span>
                </div>
              ))}
            </div>
          )
        }
      </AsyncBoundary>
    </>
  );
}
