import type { UseQueryResult } from "@tanstack/react-query";
import { Link } from "react-router";
import type { FilmProject, PipelineStage } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  Card,
  EmptyState,
  KV,
  MetricCard,
  PageHeader,
  ProgressBar,
  Skeleton,
} from "../../../shared/ui";
import { ageFromMs, formatDuration, RunStatusBadge, StageStateBadge } from "../components/core/bits";
import { useFilmSelection } from "../state";

const TAB_LINKS: { to: string; label: string }[] = [
  { to: "pipeline", label: "Pipeline" },
  { to: "story", label: "Story" },
  { to: "script", label: "Script" },
  { to: "storyboard", label: "Storyboard" },
  { to: "characters", label: "Characters" },
  { to: "assets", label: "Assets" },
  { to: "scenes", label: "Scenes" },
  { to: "shots", label: "Shots" },
  { to: "shooting", label: "Shooting" },
  { to: "edit", label: "Edit" },
  { to: "review", label: "Review" },
];

export function FilmOverviewPage() {
  const filmId = useFilmSelection();
  const projectQuery = useDesktopQuery("film_project_get", { query: { filmId } });
  const pipelineQuery = useDesktopQuery("film_pipeline_get", { query: { filmId } });

  return (
    <PageContainer wide>
      <AsyncBoundary
        query={projectQuery}
        skeleton={<div className="h-64 animate-pulse rounded-lg bg-surface-3" />}
      >
        {(film: FilmProject) => <Overview film={film} pipelineQuery={pipelineQuery} />}
      </AsyncBoundary>
    </PageContainer>
  );
}

function Overview({
  film,
  pipelineQuery,
}: {
  film: FilmProject;
  pipelineQuery: UseQueryResult<PipelineStage[], Error>;
}) {
  const currentStage = pipelineQuery.data?.find((stage) => stage.key === film.currentStage);
  return (
    <>
      <PageHeader
        title={film.title}
        description={film.description}
        crumbs={<span className="font-mono text-[10px] uppercase tracking-widest text-subtle">{film.id}</span>}
      />

      <div className="flex flex-wrap gap-2">
        {TAB_LINKS.map((tab) => (
          <Link
            key={tab.to}
            to={`/film/${tab.to}?film=${encodeURIComponent(film.id)}`}
            className="rounded-full border border-line bg-surface-2 px-2.5 py-1 text-[11px] font-medium text-accent transition-colors hover:bg-surface-3"
          >
            {tab.label}
          </Link>
        ))}
      </div>

      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-6">
        <MetricCard label="Episode" value={film.episode ?? "—"} />
        <MetricCard label="Duration target" value={formatDuration(film.durationTargetSec)} />
        <MetricCard label="Current stage" value={currentStage?.label ?? film.currentStage} />
        <MetricCard
          label="Progress"
          value={`${film.progressPct}%`}
          sub={<ProgressBar value={film.progressPct} className="mt-1" />}
        />
        <MetricCard label="Director" value={film.directorAgent ?? "unassigned"} />
        <MetricCard label="Agents" value={String(film.agentCount)} />
        <MetricCard label="Scenes" value={String(film.sceneCount)} />
        <MetricCard label="Shots" value={String(film.shotCount)} />
        <MetricCard label="Asset refs" value={String(film.assetRefCount)} />
        <MetricCard label="Render" value={<RunStatusBadge status={film.renderStatus} />} />
        <MetricCard label="Edit" value={<RunStatusBadge status={film.editStatus} />} />
        <MetricCard label="Stages done" value={`${film.doneStageCount}/${film.stageCount}`} />
      </div>

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
        <Card title="Project" className="lg:col-span-1">
          <KV
            rows={[
              { label: "Episode", value: film.episode ?? "unassigned" },
              { label: "Director agent", value: film.directorAgent ?? "unassigned" },
              { label: "Agent count", value: String(film.agentCount) },
              { label: "Created", value: ageFromMs(film.createdAt) },
              { label: "Updated", value: ageFromMs(film.updatedAt), mono: true },
            ]}
          />
        </Card>

        <Card
          title="Pipeline stages"
          subtitle={`${film.doneStageCount}/${film.stageCount} done`}
          className="lg:col-span-2"
          bodyClassName="p-0"
        >
          <AsyncBoundary
            query={pipelineQuery}
            skeleton={
              <div className="p-3.5">
                <Skeleton variant="text" count={6} />
              </div>
            }
            isEmpty={(stages: PipelineStage[]) => stages.length === 0}
            empty={
              <div className="p-3.5">
                <EmptyState icon="workflow" title="No pipeline stages" description="This project has no stages yet." />
              </div>
            }
          >
            {(stages: PipelineStage[]) => (
              <ul className="flex flex-col px-3.5 py-1">
                {stages.map((stage, index) => (
                  <li
                    key={stage.id}
                    className="flex items-center gap-3 border-b border-line/60 py-1.5 last:border-b-0"
                  >
                    <span className="w-5 shrink-0 font-mono text-[10px] text-subtle">#{index + 1}</span>
                    <span className="min-w-0 flex-1 truncate text-[12px] text-text">{stage.label}</span>
                    <span className="hidden shrink-0 text-[11px] text-muted md:block">
                      {stage.agentName ?? "unassigned"}
                    </span>
                    <span className="hidden shrink-0 text-[10px] text-subtle sm:block">
                      {ageFromMs(stage.updatedAt)}
                    </span>
                    <StageStateBadge state={stage.state} />
                  </li>
                ))}
              </ul>
            )}
          </AsyncBoundary>
        </Card>
      </div>
    </>
  );
}
