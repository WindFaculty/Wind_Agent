import { compact } from "../../../lib/format";
import { useDesktopQuery } from "../../../shared/ipc/client";
import type { ProviderModel, ProviderSummary } from "../../../shared/types/router";
import type { Series, ToneName } from "../../../shared/types/common";
import {
  AreaChart,
  AsyncBoundary,
  ChartFrame,
  DataTable,
  EmptyState,
  MetricCard,
  PageHeader,
  ReadingValue,
  Skeleton,
  type Column,
} from "../../../shared/ui";
import { readNum, since, usd } from "../format";

/** Usage view: token/cost totals plus provider and model breakdowns. */
export function UsagePage() {
  const dashboard = useDesktopQuery("router_dashboard_get", {});
  const providers = useDesktopQuery("router_providers_list", undefined);
  const models = useDesktopQuery("router_models_list", {});

  const providerColumns: Column<ProviderSummary>[] = [
    { key: "label", header: "Provider", sortable: true, sortValue: (provider) => provider.label, render: (provider) => <span className="font-medium text-text">{provider.label}</span> },
    { key: "kind", header: "Kind", mono: true, render: (provider) => provider.kind },
    {
      key: "requests",
      header: "Requests 24h",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (provider) => provider.requests24h,
      render: (provider) => compact(provider.requests24h),
    },
    {
      key: "cost",
      header: "Cost 24h",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (provider) => provider.cost24hUsd ?? -1,
      render: (provider) => <ReadingValue value={readNum(provider.cost24hUsd, "this provider did not report cost")} render={usd} />,
    },
    { key: "models", header: "Models", align: "right", mono: true, render: (provider) => String(provider.modelCount) },
    { key: "lastUsed", header: "Last used", mono: true, render: (provider) => <span className="text-muted">{since(provider.lastUsedAt)}</span> },
  ];

  const modelColumns: Column<ProviderModel>[] = [
    { key: "id", header: "Model", mono: true, sortable: true, sortValue: (model) => model.id, render: (model) => model.id },
    { key: "provider", header: "Provider", mono: true, render: (model) => model.providerId },
    {
      key: "requests",
      header: "Requests",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (model) => model.requests ?? -1,
      render: (model) => <ReadingValue value={readNum(model.requests, "no request count reported")} render={compact} />,
    },
    {
      key: "tokens",
      header: "Tokens",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (model) => model.tokens ?? -1,
      render: (model) => <ReadingValue value={readNum(model.tokens, "no token usage reported")} render={compact} />,
    },
    {
      key: "cost",
      header: "Cost",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (model) => model.costUsd ?? -1,
      render: (model) => <ReadingValue value={readNum(model.costUsd, "no cost reported")} render={usd} />,
    },
    {
      key: "latency",
      header: "P50 latency",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (model) => model.latencyP50Ms ?? -1,
      render: (model) => <ReadingValue value={readNum(model.latencyP50Ms, "no latency sample")} render={(value) => `${Math.round(value)} ms`} />,
    },
  ];

  return (
    <>
      <PageHeader title="Usage" description="Token and cost totals with provider and model breakdowns." />

      <AsyncBoundary query={dashboard} skeleton={<Skeleton variant="card" count={2} />}>
        {(data) => {
          const cost = data.series.find((series) => series.id === "cost");
          const costSeries: Series[] = cost
            ? [{ id: cost.id, label: cost.label, points: cost.points, tone: "warn" as ToneName }]
            : [];
          return (
            <>
              <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3 xl:grid-cols-6">
                <Tile label="Requests" value={data.metrics.requests} reason="no request counter" render={compact} />
                <Tile label="Input Tokens" value={data.metrics.inputTokens} reason="no input-token usage" render={compact} />
                <Tile label="Output Tokens" value={data.metrics.outputTokens} reason="no output-token usage" render={compact} />
                <Tile label="Cache Tokens" value={data.metrics.cacheTokens} reason="upstreams did not report cache reads" render={compact} />
                <Tile label="Total Tokens" value={data.metrics.totalTokens} reason="no token totals" render={compact} />
                <Tile label="Cost" value={data.metrics.costUsd} reason="no cost reported" render={usd} />
              </div>
              <ChartFrame title="Cost over time">
                <AreaChart series={costSeries} valueFormat={usd} height={150} />
              </ChartFrame>
            </>
          );
        }}
      </AsyncBoundary>

      <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
        <section className="flex flex-col gap-2">
          <h3 className="font-mono text-[10.5px] font-semibold uppercase tracking-widest text-muted">By provider</h3>
          <AsyncBoundary
            query={providers}
            isEmpty={(rows) => rows.length === 0}
            empty={<EmptyState icon="server" title="No providers configured" description="Provider usage appears here once a provider is added." />}
            skeleton={<Skeleton variant="table" />}
          >
            {(rows) => <DataTable dense columns={providerColumns} rows={rows} rowKey={(provider) => provider.id} />}
          </AsyncBoundary>
        </section>

        <section className="flex flex-col gap-2">
          <h3 className="font-mono text-[10.5px] font-semibold uppercase tracking-widest text-muted">By model</h3>
          <AsyncBoundary
            query={models}
            isEmpty={(rows) => rows.length === 0}
            empty={<EmptyState icon="layers" title="No models reported" description="Model usage appears here once a provider exposes models." />}
            skeleton={<Skeleton variant="table" />}
          >
            {(rows) => <DataTable dense columns={modelColumns} rows={rows} rowKey={(model) => `${model.providerId}/${model.id}`} />}
          </AsyncBoundary>
        </section>
      </div>
    </>
  );
}

function Tile({
  label,
  value,
  reason,
  render,
}: {
  label: string;
  value: number | null;
  reason: string;
  render: (value: number) => string;
}) {
  return <MetricCard label={label} value={<ReadingValue value={readNum(value, reason)} render={render} />} />;
}
