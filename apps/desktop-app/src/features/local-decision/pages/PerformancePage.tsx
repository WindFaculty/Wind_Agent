import { useDesktopQuery } from "../../../shared/ipc/client";
import type { ToneName } from "../../../shared/types/common";
import {
  AreaChart,
  AsyncBoundary,
  Card,
  ChartFrame,
  EmptyState,
  MetricCard,
  PageHeader,
  ProgressBar,
  ReadingValue,
  Skeleton,
} from "../../../shared/ui";
import { fallbackRateOverTime, latencyOverTime, ratio, readNum } from "../format";

export function PerformancePage() {
  const metricsQuery = useDesktopQuery("decision_metrics_get", undefined, { refetchIntervalMs: 15_000 });
  const recordsQuery = useDesktopQuery("decision_records_list", { query: { limit: 200 } });
  const statusQuery = useDesktopQuery("decision_status_get", undefined, { refetchIntervalMs: 30_000 });

  return (
    <>
      <PageHeader
        title="Performance"
        description="Decision latency, decode/prefill throughput and resource usage of the local runtime."
      />

      <AsyncBoundary query={metricsQuery} skeleton={<Skeleton variant="card" count={2} />}>
        {(metrics) => (
          <>
            <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3 xl:grid-cols-6">
              <Tile label="Latency P50" value={metrics.decisionLatencyP50Ms} reason="no decision latency samples" render={(value) => `${Math.round(value)} ms`} />
              <Tile label="Latency P95" value={metrics.decisionLatencyP95Ms} reason="no decision latency samples" render={(value) => `${Math.round(value)} ms`} />
              <Tile label="Tokens/sec decode" value={metrics.decodeTps} reason="no decode throughput sample" render={(value) => `${value.toFixed(1)} tok/s`} />
              <Tile label="Prefill speed" value={metrics.prefillTps} reason="no prefill throughput sample" render={(value) => `${Math.round(value)} tok/s`} />
              <Tile
                label="Success rate"
                value={metrics.successRate}
                reason="no completed decisions to derive a success rate"
                render={(value) => ratio(value)}
                tone={metrics.successRate != null && metrics.successRate < 0.9 ? "warn" : "ok"}
              />
              <Tile
                label="Fallback rate"
                value={metrics.fallbackRate}
                reason="no completed decisions to derive a fallback rate"
                render={(value) => ratio(value)}
                tone={metrics.fallbackRate != null && metrics.fallbackRate > 0.05 ? "warn" : "neutral"}
              />
            </div>

            <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
              <Card title="Context usage" dense>
                <ContextGauge value={metrics.contextUsedPct} />
              </Card>
              <Card title="VRAM usage" dense>
                <AsyncBoundary query={statusQuery} skeleton={<Skeleton variant="text" />}>
                  {(status) => <VramGauge usedMb={metrics.vramUsedMb} totalMb={status.vramMb} />}
                </AsyncBoundary>
              </Card>
            </div>
          </>
        )}
      </AsyncBoundary>

      <AsyncBoundary
        query={recordsQuery}
        isEmpty={(records) => records.length < 2}
        empty={
          <EmptyState
            icon="activity"
            title="No performance samples yet"
            description="Latency and fallback trends need at least two recorded decisions."
          />
        }
        skeleton={<Skeleton variant="card" count={2} />}
      >
        {(records) => (
          <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
            <ChartFrame title="Decision latency over time">
              <AreaChart
                series={[{ id: "latency", label: "Mean latency (ms)", points: latencyOverTime(records), tone: "accent" }]}
                height={150}
                valueFormat={(value) => `${Math.round(value)} ms`}
              />
            </ChartFrame>
            <ChartFrame title="Fallback rate trend">
              <AreaChart
                series={[{ id: "fallback", label: "Fallback rate (%)", points: fallbackRateOverTime(records), tone: "warn" }]}
                height={150}
                valueFormat={(value) => `${value.toFixed(1)}%`}
              />
            </ChartFrame>
          </div>
        )}
      </AsyncBoundary>
    </>
  );
}

function ContextGauge({ value }: { value: number | null }) {
  if (value == null) {
    return <ReadingValue value={readNum(value, "the runtime did not report context usage")} render={() => null} />;
  }
  return <ProgressBar value={value} tone={value > 85 ? "bad" : value > 65 ? "warn" : "accent"} label={`${value.toFixed(1)}%`} />;
}

function VramGauge({ usedMb, totalMb }: { usedMb: number | null; totalMb: number | null }) {
  if (usedMb == null || totalMb == null || totalMb <= 0) {
    return <ReadingValue value={readNum(null, "the runtime did not report VRAM usage")} render={() => null} />;
  }
  const pct = (usedMb / totalMb) * 100;
  return (
    <div className="flex flex-col gap-1.5">
      <div className="font-mono text-[11px] text-muted">
        {usedMb.toLocaleString()} / {totalMb.toLocaleString()} MB
      </div>
      <ProgressBar value={pct} tone={pct > 85 ? "bad" : pct > 65 ? "warn" : "accent"} label={`${pct.toFixed(1)}%`} />
    </div>
  );
}

function Tile({
  label,
  value,
  reason,
  render,
  tone,
}: {
  label: string;
  value: number | null;
  reason: string;
  render: (value: number) => string;
  tone?: ToneName;
}) {
  return <MetricCard label={label} tone={tone} value={<ReadingValue value={readNum(value, reason)} render={render} />} />;
}
