import { Link } from "react-router";
import type { AgentSessionSummary } from "../../../shared/types/agent";
import { reading, unavailable, type Reading } from "../../../shared/types/common";
import type { FilmProjectSummary } from "../../../shared/types/film";
import type { LocalModelStatus } from "../../../shared/types/localDecision";
import type { ProjectOutput } from "../../../shared/types/projects";
import type { RouterDashboard } from "../../../shared/types/router";
import { compact, relativeAge } from "../../../lib/format";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { AsyncBoundary } from "../../../shared/ui";
import {
  Badge,
  Card,
  KV,
  MetricCard,
  PageHeader,
  ReadingValue,
  StatusDot,
} from "../../../shared/ui";

/**
 * Overview is composition, not a feature (`wind_agent_v1.md` section 9):
 * recent session, active film, recent project, router health, local model
 * status, runtime health. No dedicated backend command exists, and none should.
 */
export function OverviewPage() {
  return (
    <PageContainer wide>
      <PageHeader
        title="Overview"
        description="Recent work, runtime health and subsystem status at a glance."
      />
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2 xl:grid-cols-3">
        <RecentSessionCard />
        <ActiveFilmCard />
        <RecentProjectCard />
        <RouterHealthCard />
        <LocalModelCard />
        <RuntimeCard />
      </div>
    </PageContainer>
  );
}

function CardLink({ to, children }: { to: string; children: string }) {
  return (
    <Link to={to} className="text-[11px] font-medium text-accent hover:underline">
      {children}
    </Link>
  );
}

function RecentSessionCard() {
  const query = useDesktopQuery("agent_sessions_list", undefined);
  return (
    <Card title="Recent session" subtitle="Main agent" actions={<CardLink to="/agent">Open Agent</CardLink>}>
      <AsyncBoundary
        query={query}
        isEmpty={(sessions) => sessions.length === 0}
        empty={<span className="text-xs text-muted">No sessions yet.</span>}
        skeleton={<div className="h-20 animate-pulse rounded bg-surface-3" />}
      >
        {(sessions) => {
          const sorted = [...sessions].sort((a, b) => b.updatedAt - a.updatedAt);
          const session = sorted[0] as AgentSessionSummary;
          const totalTokens: Reading<number> =
            session.tokens.total != null
              ? reading(session.tokens.total)
              : unavailable("no usage recorded for this session");
          return (
            <div className="flex flex-col gap-1">
              <div className="flex items-center gap-2">
                <StatusDot tone={session.runtimeState === "RUNNING" ? "ok" : "neutral"} pulse={session.runtimeState === "RUNNING"} />
                <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-heading">{session.title}</span>
                <Badge tone={session.runtimeState === "RUNNING" ? "ok" : "neutral"}>{session.runtimeState}</Badge>
              </div>
              <KV
                rows={[
                  { label: "Model", value: session.model ?? "unknown", mono: true },
                  { label: "Turns", value: String(session.turnCount) },
                  { label: "Tokens", value: <ReadingValue value={totalTokens} render={(value) => compact(value)} /> },
                  { label: "Updated", value: relativeAge(String(session.updatedAt)) },
                ]}
              />
            </div>
          );
        }}
      </AsyncBoundary>
    </Card>
  );
}

function ActiveFilmCard() {
  const query = useDesktopQuery("film_projects_list", undefined);
  return (
    <Card title="Active film" subtitle="Film Studio" actions={<CardLink to="/film">Open Film Studio</CardLink>}>
      <AsyncBoundary
        query={query}
        isEmpty={(films) => films.length === 0}
        empty={<span className="text-xs text-muted">No film projects.</span>}
        skeleton={<div className="h-20 animate-pulse rounded bg-surface-3" />}
      >
        {(films) => {
          const film = [...films].sort((a, b) => b.updatedAt - a.updatedAt)[0] as FilmProjectSummary;
          return (
            <div className="flex flex-col gap-1">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-heading">{film.title}</span>
                <Badge tone={film.progressPct >= 100 ? "ok" : "accent"}>{film.progressPct}%</Badge>
              </div>
              <KV
                rows={[
                  { label: "Stage", value: film.currentStage, mono: true },
                  { label: "Director", value: film.directorAgent ?? "unassigned" },
                  { label: "Scenes / Shots", value: `${film.sceneCount} / ${film.shotCount}` },
                  { label: "Render", value: film.renderStatus },
                ]}
              />
            </div>
          );
        }}
      </AsyncBoundary>
    </Card>
  );
}

function RecentProjectCard() {
  const query = useDesktopQuery("projects_outputs_list", undefined);
  return (
    <Card title="Recent output" subtitle="Projects" actions={<CardLink to="/projects">Open Projects</CardLink>}>
      <AsyncBoundary
        query={query}
        isEmpty={(outputs) => outputs.length === 0}
        empty={<span className="text-xs text-muted">No final outputs.</span>}
        skeleton={<div className="h-20 animate-pulse rounded bg-surface-3" />}
      >
        {(outputs) => {
          const output = [...outputs].sort((a, b) => b.renderedAt - a.renderedAt)[0] as ProjectOutput;
          return (
            <div className="flex items-center gap-3">
              <div className="flex h-12 w-20 items-center justify-center overflow-hidden rounded border border-line bg-surface-3">
                {output.posterUrl ? (
                  <img src={output.posterUrl} alt="" className="h-full w-full object-cover" />
                ) : (
                  <span className="font-mono text-[9px] text-subtle">{output.width}×{output.height}</span>
                )}
              </div>
              <div className="min-w-0 flex-1">
                <div className="truncate text-[13px] font-medium text-heading">{output.title}</div>
                <div className="mt-0.5 text-[11px] text-muted">
                  v{output.version} · {Math.round(output.durationSec / 60)}m · {relativeAge(String(output.renderedAt))}
                </div>
              </div>
            </div>
          );
        }}
      </AsyncBoundary>
    </Card>
  );
}

function RouterHealthCard() {
  const query = useDesktopQuery("router_dashboard_get", {}, { refetchIntervalMs: 20_000 });
  return (
    <Card title="Router health" subtitle="Provider traffic" actions={<CardLink to="/router/health">Open Health</CardLink>}>
      <AsyncBoundary
        query={query}
        skeleton={<div className="h-20 animate-pulse rounded bg-surface-3" />}
      >
        {(dashboard) => {
          const metrics: RouterDashboard["metrics"] = dashboard.metrics;
          return (
            <div className="grid grid-cols-2 gap-2">
              <MetricCard label="Requests" value={metrics.requests ?? "unknown"} />
              <MetricCard label="Error rate" value={metrics.errorRate != null ? `${metrics.errorRate.toFixed(1)}%` : "unknown"} tone={metrics.errorRate != null && metrics.errorRate > 5 ? "bad" : "neutral"} />
              <MetricCard label="TTFT" value={metrics.ttftMs != null ? `${Math.round(metrics.ttftMs)} ms` : "unknown"} />
              <MetricCard label="Cost" value={metrics.costUsd != null ? `$${metrics.costUsd.toFixed(2)}` : "unknown"} />
            </div>
          );
        }}
      </AsyncBoundary>
    </Card>
  );
}

function LocalModelCard() {
  const query = useDesktopQuery("decision_status_get", undefined);
  return (
    <Card title="Local decision model" subtitle="Fast tool/action decisions" actions={<CardLink to="/local-decision">Open</CardLink>}>
      <AsyncBoundary
        query={query}
        skeleton={<div className="h-20 animate-pulse rounded bg-surface-3" />}
      >
        {(status: LocalModelStatus) =>
          status.configured ? (
            <KV
              rows={[
                { label: "Model", value: status.modelName ?? "unknown", mono: true },
                { label: "Quantization", value: status.quantization ?? "unknown" },
                { label: "State", value: <Badge tone={status.state === "ready" ? "ok" : "warn"}>{status.state}</Badge> },
                { label: "Runtime", value: status.runtime ?? "unselected" },
              ]}
            />
          ) : (
            <div className="flex flex-col gap-1.5">
              <div className="text-[12px] font-medium text-warn">Local model not configured</div>
              <div className="text-[11px] leading-relaxed text-muted">
                No runtime has been selected. Decisions fall back to the main model until a runtime is chosen.
              </div>
            </div>
          )
        }
      </AsyncBoundary>
    </Card>
  );
}

function RuntimeCard() {
  const query = useDesktopQuery("app_status", undefined, { refetchIntervalMs: 15_000 });
  return (
    <Card title="Runtime" subtitle="Desktop host" actions={<CardLink to="/settings/diagnostics">Diagnostics</CardLink>}>
      <AsyncBoundary
        query={query}
        skeleton={<div className="h-20 animate-pulse rounded bg-surface-3" />}
      >
        {(status) => (
          <KV
            rows={[
              { label: "Channel", value: status.channel, mono: true },
              { label: "Version", value: status.version, mono: true },
              { label: "Model", value: status.model ?? "unknown", mono: true },
              { label: "Workspace", value: status.workspace_root, mono: true },
            ]}
          />
        )}
      </AsyncBoundary>
    </Card>
  );
}
