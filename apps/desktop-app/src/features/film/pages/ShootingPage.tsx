import type { ShootingView } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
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

const QUEUE_REASON = "wired by desktop/10-film-recording / desktop/11-film-unreal";

type RenderRow = ShootingView["renderQueue"][number];
type TakeRow = ShootingView["takes"][number];

export function ShootingPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_shooting_get", { query: { filmId } });

  const queueColumns: Column<RenderRow>[] = [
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
        description="Unreal render queue and take log. Read-only in Foundation."
        actions={
          <>
            <DisabledAction label="Render all" icon="play" reason={QUEUE_REASON} />
            <DisabledAction label="Capture take" icon="clapper" reason={QUEUE_REASON} />
          </>
        }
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

            <Card
              title="Render queue"
              subtitle={`${view.renderQueue.length} jobs`}
              bodyClassName="p-0"
            >
              <DataTable
                columns={queueColumns}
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
                      description="takes arrive with desktop/10-film-recording"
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
