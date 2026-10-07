import { useQueryClient } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { compact } from "../../../lib/format";
import { useDesktopEvents, useDesktopQuery } from "../../../shared/ipc/client";
import type { Series, ToneName } from "../../../shared/types/common";
import type { RouterDashboard, RouterSeriesId } from "../../../shared/types/router";
import {
  AreaChart,
  AsyncBoundary,
  BarChart,
  ChartFrame,
  EmptyState,
  MetricCard,
  PageHeader,
  ReadingValue,
  Section,
  Skeleton,
  type IconName,
} from "../../../shared/ui";
import { readNum, usd } from "../format";

const TRAFFIC_EVENTS = [
  "router.usage.updated",
  "router.request.started",
  "router.request.completed",
  "router.request.failed",
] as const;

const SERIES_TONE: Record<RouterSeriesId, ToneName> = {
  requests: "accent",
  tokens: "info",
  cost: "warn",
  errors: "bad",
};

const SERIES_TITLE: Record<RouterSeriesId, string> = {
  requests: "Requests over time",
  tokens: "Tokens over time",
  cost: "Cost over time",
  errors: "Errors over time",
};

/**
 * Router telemetry dashboard (`wind_agent_v1.md` section 14, Dashboard).
 * Every metric goes through `Reading` semantics: a missing measurement reads
 * "unknown", never `0`.
 */
export function RouterDashboardPage() {
  const client = useQueryClient();
  const query = useDesktopQuery("router_dashboard_get", {}, { refetchIntervalMs: 15_000 });

  useDesktopEvents(TRAFFIC_EVENTS, () => {
    void client.invalidateQueries({ queryKey: ["router_dashboard_get"] });
  });

  return (
    <>
      <PageHeader title="Dashboard" description="Router telemetry for the last 24 hours." />
      <AsyncBoundary
        query={query}
        isEmpty={(dashboard) => dashboard.series.length === 0 && dashboard.providerTraffic.length === 0 && dashboard.metrics.requests == null}
        empty={<EmptyState icon="activity" title="No router traffic" description="No request has been routed in this window yet." />}
        skeleton={<Skeleton variant="card" count={3} />}
      >
        {(dashboard) => <DashboardBody dashboard={dashboard} />}
      </AsyncBoundary>
    </>
  );
}

function DashboardBody({ dashboard }: { dashboard: RouterDashboard }) {
  const metrics = dashboard.metrics;
  return (
    <>
      <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3 xl:grid-cols-5">
        <Tile label="Requests" value={metrics.requests} reason="the router reported no request counter" render={compact} icon="activity" />
        <Tile label="Active Requests" value={metrics.activeRequests} reason="the router reported no in-flight counter" render={compact} icon="zap" />
        <Tile label="Input Tokens" value={metrics.inputTokens} reason="no input-token usage recorded" render={compact} />
        <Tile label="Output Tokens" value={metrics.outputTokens} reason="no output-token usage recorded" render={compact} />
        <Tile label="Cache Tokens" value={metrics.cacheTokens} reason="upstreams did not report cache reads" render={compact} />
        <Tile label="Total Tokens" value={metrics.totalTokens} reason="the router reported no token totals" render={compact} />
        <Tile label="Cost" value={metrics.costUsd} reason="the router reported no cost" render={usd} />
        <Tile
          label="Error Rate"
          value={metrics.errorRate}
          reason="no completed requests to derive an error rate"
          render={(value) => `${value.toFixed(1)}%`}
          tone={metrics.errorRate != null && metrics.errorRate > 5 ? "bad" : "neutral"}
        />
        <Tile
          label="Rate-limit Count"
          value={metrics.rateLimited}
          reason="the router reported no rate-limit events"
          render={compact}
          tone={metrics.rateLimited != null && metrics.rateLimited > 0 ? "warn" : "neutral"}
        />
      </div>

      <Section title="Performance">
        <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3 xl:grid-cols-5">
          <Tile label="Latency P50" value={metrics.latencyP50Ms} reason="no latency samples" render={(value) => `${Math.round(value)} ms`} />
          <Tile label="Latency P95" value={metrics.latencyP95Ms} reason="no latency samples" render={(value) => `${Math.round(value)} ms`} />
          <Tile label="Latency P99" value={metrics.latencyP99Ms} reason="no latency samples" render={(value) => `${Math.round(value)} ms`} />
          <Tile label="TTFT" value={metrics.ttftMs} reason="no time-to-first-token sample" render={(value) => `${Math.round(value)} ms`} />
          <Tile label="Tokens/sec" value={metrics.tokensPerSec} reason="no streaming throughput sample" render={(value) => `${value.toFixed(1)} tok/s`} />
        </div>
      </Section>

      <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
        {(["requests", "tokens", "cost", "errors"] as const).map((id) => (
          <ChartFrame key={id} title={SERIES_TITLE[id]}>
            <AreaChart
              series={seriesFor(dashboard, id)}
              height={150}
              valueFormat={(value) => (id === "cost" ? usd(value) : compact(value))}
            />
          </ChartFrame>
        ))}
      </div>

      <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
        <ChartFrame title="Provider traffic">
          <BarChart
            data={dashboard.providerTraffic.map((traffic) => ({
              label: traffic.label,
              value: traffic.requests,
              hint: `${traffic.share.toFixed(1)}% of requests`,
            }))}
            valueFormat={compact}
          />
        </ChartFrame>
        <ChartFrame title="Model traffic">
          <BarChart
            data={dashboard.modelTraffic.map((traffic) => ({
              label: traffic.model,
              value: traffic.requests,
              hint: `${traffic.share.toFixed(1)}% of requests`,
              tone: "info" as ToneName,
            }))}
            valueFormat={compact}
          />
        </ChartFrame>
      </div>
    </>
  );
}

function seriesFor(dashboard: RouterDashboard, id: RouterSeriesId): Series[] {
  const found = dashboard.series.find((candidate) => candidate.id === id);
  if (!found) return [];
  return [{ id: found.id, label: found.label, points: found.points, tone: SERIES_TONE[id] }];
}

function Tile({
  label,
  value,
  reason,
  render,
  tone,
  icon,
}: {
  label: string;
  value: number | null;
  reason: string;
  render: (value: number) => ReactNode;
  tone?: ToneName;
  icon?: IconName;
}) {
  return <MetricCard label={label} tone={tone} icon={icon} value={<ReadingValue value={readNum(value, reason)} render={render} />} />;
}
