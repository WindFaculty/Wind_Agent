import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "react-router";
import { compact } from "../../../lib/format";
import { useDesktopEvents, useDesktopQuery } from "../../../shared/ipc/client";
import type { ToneName } from "../../../shared/types/common";
import type { DecisionMetrics, DecisionRecord } from "../../../shared/types/localDecision";
import {
  AreaChart,
  AsyncBoundary,
  Badge,
  ChartFrame,
  DataTable,
  EmptyState,
  Icon,
  MetricCard,
  PageHeader,
  ReadingValue,
  Section,
  Skeleton,
  type Column,
} from "../../../shared/ui";
import { KIND_LABEL, decisionsOverTime, kindTone, preview, ratio, readNum, resultTone, since } from "../format";

const LIVE_EVENTS = ["decision.request", "decision.result", "decision.fallback", "decision.performance.updated"] as const;

export function DecisionOverviewPage() {
  const statusQuery = useDesktopQuery("decision_status_get", undefined, { refetchIntervalMs: 30_000 });
  return (
    <>
      <PageHeader
        title="Overview"
        description="Local decision model health, throughput and the most recent decisions."
      />
      <AsyncBoundary query={statusQuery} skeleton={<Skeleton variant="card" count={3} />}>
        {(status) => (status.configured ? <ConfiguredOverview /> : <NotConfiguredPanel />)}
      </AsyncBoundary>
    </>
  );
}

/**
 * The explicit "not configured" state from the plan. The Foundation build must
 * never pretend a runtime exists: the panel names the state and routes the
 * operator to the Runtime tab.
 */
function NotConfiguredPanel() {
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-warn/40 bg-warn-soft px-4 py-4">
      <div className="flex items-center gap-2 text-[13px] font-semibold uppercase tracking-wide text-warn">
        <Icon name="alert" size={15} />
        Local model not configured
      </div>
      <p className="text-[13px] font-medium text-heading">No runtime has been selected.</p>
      <p className="max-w-2xl text-xs leading-relaxed text-muted">
        The local decision model is optional. Until the engine (Deem-9B-v1 over llama.cpp) is loaded, tool, browser,
        desktop and UI decisions fall back to the main model.
      </p>
      <div>
        <Link to="/local-decision/runtime" className="text-xs font-medium text-accent hover:underline">
          Open the Runtime tab →
        </Link>
      </div>
    </div>
  );
}

function ConfiguredOverview() {
  const client = useQueryClient();
  const metricsQuery = useDesktopQuery("decision_metrics_get", undefined, { refetchIntervalMs: 15_000 });
  const recordsQuery = useDesktopQuery("decision_records_list", { query: { limit: 200 } });

  useDesktopEvents(LIVE_EVENTS, () => {
    void client.invalidateQueries({ queryKey: ["decision_metrics_get"] });
    void client.invalidateQueries({ queryKey: ["decision_records_list"] });
  });

  return (
    <>
      <AsyncBoundary query={metricsQuery} skeleton={<Skeleton variant="card" count={2} />}>
        {(metrics) => <MetricsGrid metrics={metrics} />}
      </AsyncBoundary>
      <AsyncBoundary
        query={recordsQuery}
        isEmpty={(records) => records.length === 0}
        empty={
          <EmptyState
            icon="decision"
            title="No decisions recorded yet"
            description="Decisions appear here as soon as the local model handles a request."
          />
        }
        skeleton={<Skeleton variant="card" count={2} />}
      >
        {(records) => <RecentDecisions records={records} />}
      </AsyncBoundary>
    </>
  );
}

function MetricsGrid({ metrics }: { metrics: DecisionMetrics }) {
  return (
    <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
      <Tile label="Requests" value={metrics.requests} reason="the runtime reported no request counter" render={compact} />
      <Tile
        label="Decision latency"
        value={metrics.decisionLatencyP50Ms}
        reason="no decision latency samples"
        render={(value) => `${Math.round(value)} ms`}
      />
      <Tile
        label="Tokens/sec decode"
        value={metrics.decodeTps}
        reason="no decode throughput sample"
        render={(value) => `${value.toFixed(1)} tok/s`}
      />
      <Tile
        label="Prefill speed"
        value={metrics.prefillTps}
        reason="no prefill throughput sample"
        render={(value) => `${Math.round(value)} tok/s`}
      />
      <Tile
        label="Context usage"
        value={metrics.contextUsedPct}
        reason="the runtime did not report context usage"
        render={(value) => `${value.toFixed(1)}%`}
      />
      <Tile
        label="VRAM usage"
        value={metrics.vramUsedMb}
        reason="the runtime did not report VRAM usage"
        render={(value) => `${Math.round(value).toLocaleString()} MB`}
      />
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
  );
}

function RecentDecisions({ records }: { records: DecisionRecord[] }) {
  const navigate = useNavigate();
  const columns: Column<DecisionRecord>[] = [
    { key: "at", header: "Time", mono: true, render: (record) => since(record.at) },
    {
      key: "kind",
      header: "Kind",
      render: (record) => <Badge tone={kindTone(record.kind)}>{KIND_LABEL[record.kind]}</Badge>,
    },
    { key: "input", header: "Input", render: (record) => <span className="text-muted">{preview(record.input, 52)}</span> },
    {
      key: "latency",
      header: "Latency",
      align: "right",
      mono: true,
      render: (record) => `${Math.round(record.latencyMs)} ms`,
    },
    {
      key: "fallback",
      header: "Fallback",
      render: (record) => (record.fallback ? <Badge tone="warn">fallback</Badge> : <span className="text-subtle">—</span>),
    },
    {
      key: "result",
      header: "Result",
      render: (record) => <Badge tone={resultTone(record.result)}>{record.result}</Badge>,
    },
  ];

  return (
    <>
      <ChartFrame title="Decisions over time">
        {records.length >= 2 ? (
          <AreaChart
            series={[{ id: "decisions", label: "Decisions", points: decisionsOverTime(records), tone: "accent" }]}
            height={140}
          />
        ) : (
          <div className="flex h-24 items-center justify-center text-xs text-subtle">Not enough samples to chart yet.</div>
        )}
      </ChartFrame>
      <Section
        title="Recent decisions"
        actions={
          <Link to="/local-decision/decisions" className="text-[11px] font-medium text-accent hover:underline">
            Open Decisions
          </Link>
        }
      >
        <DataTable
          dense
          columns={columns}
          rows={records.slice(0, 5)}
          rowKey={(record) => record.id}
          onRowClick={() => navigate("/local-decision/decisions")}
        />
      </Section>
    </>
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
