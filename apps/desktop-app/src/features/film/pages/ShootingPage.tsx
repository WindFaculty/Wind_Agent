import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { ShootingView } from "../../../shared/types/film";
import {
  desktopQueryKey,
  useDesktopCommand,
  useDesktopQuery,
} from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  Button,
  Card,
  DataTable,
  EmptyState,
  Icon,
  PageHeader,
  ProgressBar,
  type Column,
} from "../../../shared/ui";
import { ageFromMs } from "../components/core/bits";
import {
  DisabledAction,
  QueueStateBadge,
  queueTone,
  TakeResultBadge,
  UnavailablePanel,
} from "../components/production/ProductionBits";
import { useFilmSelection } from "../state";

const BULK_REASON = "bulk render is not implemented: render a shot from its queue row";

type RenderRow = ShootingView["renderQueue"][number];
type TakeRow = ShootingView["takes"][number];

export function ShootingPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_shooting_get", { query: { filmId } });
  const queryClient = useQueryClient();
  const renderShot = useDesktopCommand("film_shooting_render");
  const [renderingShot, setRenderingShot] = useState<string | null>(null);

  const enqueue = async (shotId: string) => {
    setRenderingShot(shotId);
    try {
      const updated = await renderShot.mutateAsync({ query: { filmId, shotId } });
      queryClient.setQueryData(
        desktopQueryKey("film_shooting_get", { query: { filmId } }),
        updated,
      );
    } catch {
      // The typed refusal is rendered below; the mutation keeps the error.
    } finally {
      setRenderingShot(null);
    }
  };

  const queueColumns = (view: ShootingView): Column<RenderRow>[] => [
    {
      key: "shot",
      header: "Shot",
      render: (row) => (
        <div className="min-w-0">
          <div className="truncate text-[12px] text-text">{row.label}</div>
          <div className="font-mono text-[10.5px] text-subtle">{row.shotId}</div>
        </div>
      ),
    },
    {
      key: "state",
      header: "State",
      width: "110px",
      render: (row) => <QueueStateBadge state={row.state} />,
    },
    {
      key: "progress",
      header: "Progress",
      width: "200px",
      render: (row) => (
        <ProgressBar value={row.progressPct} tone={queueTone(row.state)} label={`${row.progressPct}%`} />
      ),
    },
    {
      key: "started",
      header: "Started",
      width: "100px",
      render: (row) => <span className="text-[11px] text-muted">{ageFromMs(row.startedAt)}</span>,
    },
    {
      key: "action",
      header: "",
      width: "104px",
      render: (row) => {
        const canRender =
          view.engineStatus === "available" && (row.state === "queued" || row.state === "failed");
        if (!canRender) {
          const reason =
            view.engineStatus !== "available"
              ? view.engineMessage ?? "The Unreal engine is not available on this machine."
              : `shot is already ${row.state}`;
          return <DisabledAction label="Render" icon="play" reason={reason} />;
        }
        return (
          <Button
            size="sm"
            icon="play"
            loading={renderingShot === row.shotId}
            onClick={() => void enqueue(row.shotId)}
          >
            Render
          </Button>
        );
      },
    },
  ];

  const takeColumns: Column<TakeRow>[] = [
    { key: "shot", header: "Shot", render: (row) => <span className="font-mono text-[11px]">{row.shotId}</span> },
    { key: "take", header: "Take", width: "64px", mono: true, render: (row) => `t${row.take}` },
    {
      key: "result",
      header: "Result",
      width: "96px",
      render: (row) => <TakeResultBadge ok={row.ok} />,
    },
    {
      key: "note",
      header: "Note",
      render: (row) => <span className="text-[11.5px] text-muted">{row.note ?? "—"}</span>,
    },
    {
      key: "at",
      header: "Captured",
      width: "100px",
      render: (row) => <span className="text-[11px] text-muted">{ageFromMs(row.at)}</span>,
    },
  ];

  return (
    <PageContainer wide>
      <PageHeader
        title="Shooting"
        description="Unreal render queue and take log. Renders run through the Unreal plugin."
        actions={<DisabledAction label="Render all" icon="play" reason={BULK_REASON} />}
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
      >
        {(view: ShootingView) => (
          <div className="flex flex-col gap-5">
            {view.engineStatus === "unavailable" ? (
              <UnavailablePanel
                title="UNREAL UNAVAILABLE"
                message={view.engineMessage ?? "The Unreal engine bridge is not available on this machine."}
                hint={`render engine: ${view.renderEngine} · engine status: ${view.engineStatus}`}
              />
            ) : (
              <div className="flex items-center gap-2 rounded-lg border border-line bg-surface-2 px-4 py-3 text-xs text-muted">
                <Icon name="clapper" size={15} className="text-accent" />
                <span>
                  render engine: <span className="font-mono text-[11px] text-text">{view.renderEngine}</span>
                  {" · "}status: <span className="font-mono text-[11px] text-text">{view.engineStatus}</span>
                </span>
              </div>
            )}

            {renderShot.error ? (
              <div
                role="alert"
                className="rounded-lg border border-bad/40 bg-bad-soft px-4 py-3 text-xs text-text"
              >
                Render refused: {renderShot.error.message}
              </div>
            ) : null}

            <Card
              title="Render queue"
              subtitle={`${view.renderQueue.length} jobs`}
              bodyClassName="p-0"
            >
              <DataTable
                columns={queueColumns(view)}
                rows={view.renderQueue}
                rowKey={(row) => row.shotId}
                empty={
                  <div className="p-3.5">
                    <EmptyState
                      icon="clapper"
                      title="Render queue is empty"
                      description="No shots are queued for render."
                    />
                  </div>
                }
              />
            </Card>

            <Card title="Takes" subtitle={`${view.takes.length} captured`} bodyClassName="p-0">
              <DataTable
                columns={takeColumns}
                rows={view.takes}
                rowKey={(row) => `${row.shotId}-${row.take}`}
                empty={
                  <div className="p-3.5">
                    <EmptyState
                      icon="clapper"
                      title="No takes"
                      description="A take appears here when a render completes."
                    />
                  </div>
                }
              />
            </Card>
          </div>
        )}
      </AsyncBoundary>
    </PageContainer>
  );
}
