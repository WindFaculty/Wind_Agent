import { useQueryClient } from "@tanstack/react-query";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { pushToast } from "../../../shared/state/uiStore";
import type { ProviderHealth, ProviderHealthEntry } from "../../../shared/types/router";
import {
  AsyncBoundary,
  Badge,
  Button,
  DataTable,
  EmptyState,
  PageHeader,
  ReadingValue,
  Skeleton,
  type Column,
} from "../../../shared/ui";
import { healthTone, readNum, since, timestamp } from "../format";

const BANNER_CLASS: Record<ProviderHealth, string> = {
  healthy: "border-ok/40 bg-ok-soft",
  degraded: "border-warn/40 bg-warn-soft",
  offline: "border-bad/40 bg-bad-soft",
  unknown: "border-line bg-surface-2",
};

/** Router/provider health with per-provider probe (`wind_agent_v1.md` section 14). */
export function HealthPage() {
  const query = useDesktopQuery("router_health_get", undefined, { refetchIntervalMs: 30_000 });
  const probe = useDesktopCommand("router_provider_probe");
  const client = useQueryClient();

  const handleProbe = (entry: ProviderHealthEntry) => {
    probe.mutate(
      { query: { providerId: entry.providerId } },
      {
        onSuccess: (result) => {
          pushToast(
            `${result.label}: ${result.health}${result.latencyMs != null ? ` · ${Math.round(result.latencyMs)} ms` : ""}${
              result.message ? ` — ${result.message}` : ""
            }`,
            result.health === "healthy" ? "ok" : "warn",
          );
          void client.invalidateQueries({ queryKey: ["router_health_get"] });
          void client.invalidateQueries({ queryKey: ["router_providers_list"] });
        },
        onError: (error) => pushToast(`${entry.label}: probe failed — ${error.message}`, "bad"),
      },
    );
  };

  const columns: Column<ProviderHealthEntry>[] = [
    {
      key: "provider",
      header: "Provider",
      sortable: true,
      sortValue: (entry) => entry.label,
      render: (entry) => (
        <div className="flex flex-col">
          <span className="font-medium text-text">{entry.label}</span>
          <span className="font-mono text-[10.5px] text-subtle">{entry.providerId}</span>
        </div>
      ),
    },
    {
      key: "health",
      header: "Status",
      sortable: true,
      sortValue: (entry) => entry.health,
      render: (entry) => (
        <Badge tone={healthTone(entry.health)} dot>
          {entry.health}
        </Badge>
      ),
    },
    {
      key: "latency",
      header: "Latency",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (entry) => entry.latencyMs ?? -1,
      render: (entry) => <ReadingValue value={readNum(entry.latencyMs, "no probe latency recorded")} render={(value) => `${Math.round(value)} ms`} />,
    },
    {
      key: "checkedAt",
      header: "Checked",
      mono: true,
      sortable: true,
      sortValue: (entry) => entry.checkedAt,
      render: (entry) => <span title={timestamp(entry.checkedAt)}>{since(entry.checkedAt)}</span>,
    },
    {
      key: "message",
      header: "Message",
      render: (entry) => <span className="text-muted">{entry.message ?? "—"}</span>,
    },
    {
      key: "actions",
      header: "",
      align: "right",
      render: (entry) => (
        <Button
          size="sm"
          icon="activity"
          loading={probe.isPending && probe.variables?.query.providerId === entry.providerId}
          onClick={() => handleProbe(entry)}
        >
          Probe now
        </Button>
      ),
    },
  ];

  return (
    <>
      <PageHeader title="Health" description="Provider reachability, latency and the last check result." />

      <AsyncBoundary
        query={query}
        isEmpty={(health) => health.providers.length === 0}
        empty={<EmptyState icon="activity" title="No provider health entries" description="Add a provider to start tracking its health." />}
        skeleton={<Skeleton variant="table" />}
      >
        {(health) => {
          const attention = health.providers.filter((provider) => provider.health !== "healthy").length;
          return (
            <>
              <div className={`flex flex-wrap items-center gap-2 rounded-lg border px-3.5 py-2.5 ${BANNER_CLASS[health.status]}`}>
                <Badge tone={healthTone(health.status)} dot>
                  {health.status}
                </Badge>
                <span className="text-[12.5px] text-text">
                  {attention === 0
                    ? `All ${health.providers.length} providers are healthy.`
                    : `${attention} of ${health.providers.length} providers need attention.`}
                </span>
                <span className="ml-auto font-mono text-[10.5px] text-muted">updated {since(health.updatedAt)}</span>
              </div>
              <DataTable columns={columns} rows={health.providers} rowKey={(entry) => entry.providerId} />
            </>
          );
        }}
      </AsyncBoundary>
    </>
  );
}
