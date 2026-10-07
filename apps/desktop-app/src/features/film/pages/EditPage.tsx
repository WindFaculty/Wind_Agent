import type { EditView } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  Card,
  DataTable,
  EmptyState,
  Icon,
  KV,
  PageHeader,
  ProgressBar,
  type Column,
} from "../../../shared/ui";
import {
  ColorStatusBadge,
  DisabledAction,
  UnavailablePanel,
} from "../components/production/ProductionBits";
import { TimelineTracks } from "../components/production/TimelineTracks";
import { useFilmSelection } from "../state";

const DAVINCI_REASON = "wired by desktop/12-film-davinci";
const DAVINCI_FALLBACK =
  "DaVinci Resolve unavailable — editing falls back once desktop/12-film-davinci lands";

type SubtitleRow = EditView["subtitles"][number];

export function EditPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_edit_get", { query: { filmId } });

  const subtitleColumns: Column<SubtitleRow>[] = [
    { key: "language", header: "Language", width: "100px", mono: true, render: (row) => row.language },
    { key: "lines", header: "Lines", width: "76px", mono: true, render: (row) => String(row.lines) },
    {
      key: "state",
      header: "State",
      render: (row) => (
        <span className={row.done ? "text-ok" : "text-warn"}>{row.done ? "done" : "in progress"}</span>
      ),
    },
  ];

  return (
    <PageContainer wide>
      <PageHeader
        title="Edit"
        description="Timeline assembly, transitions and subtitle tracks. Read-only in Foundation."
        actions={<DisabledAction label="Export cut" icon="download" reason={DAVINCI_REASON} />}
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
      >
        {(view: EditView) => {
          const clipCount = view.timeline.reduce((sum, track) => sum + track.clips.length, 0);
          return (
            <div className="flex flex-col gap-5">
              {view.toolStatus === "unavailable" ? (
                <UnavailablePanel
                  title="DAVINCI UNAVAILABLE"
                  message={view.toolMessage ?? DAVINCI_FALLBACK}
                  hint={`edit tool: ${view.tool} · tool status: ${view.toolStatus}`}
                />
              ) : (
                <div className="flex items-center gap-2 rounded-lg border border-line bg-surface-2 px-4 py-3 text-xs text-muted">
                  <Icon name="video" size={15} className="text-accent" />
                  <span>
                    edit tool: <span className="font-mono text-[11px] text-text">{view.tool}</span>
                    {" · "}status: <span className="font-mono text-[11px] text-text">{view.toolStatus}</span>
                  </span>
                </div>
              )}

              <Card title="Timeline" subtitle={`${view.timeline.length} tracks · ${clipCount} clips`}>
                {view.timeline.length === 0 ? (
                  <EmptyState
                    icon="video"
                    title="No timeline"
                    description="No cut has been assembled for this film yet."
                  />
                ) : (
                  <TimelineTracks tracks={view.timeline} />
                )}
              </Card>

              <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
                <Card title="Transitions" subtitle={`${view.transitions.length} placed`}>
                  {view.transitions.length === 0 ? (
                    <span className="text-[11.5px] text-muted">No transitions placed.</span>
                  ) : (
                    <ul className="flex flex-col">
                      {view.transitions.map((transition) => (
                        <li
                          key={transition.id}
                          className="flex items-center gap-2 border-b border-line/60 py-1.5 last:border-b-0"
                        >
                          <Icon name="wand" size={12} className="shrink-0 text-subtle" />
                          <span className="min-w-0 flex-1 truncate text-[12px] text-text">
                            {transition.label}
                          </span>
                          <span className="shrink-0 font-mono text-[10.5px] text-subtle">
                            {transition.atSec.toFixed(1)}s
                          </span>
                        </li>
                      ))}
                    </ul>
                  )}
                </Card>

                <Card title="Color">
                  <KV
                    rows={[
                      { label: "Color status", value: <ColorStatusBadge status={view.colorStatus} /> },
                      {
                        label: "Render job",
                        value: view.renderJob ? `${view.renderJob.state} · ${view.renderJob.progressPct}%` : "none",
                      },
                    ]}
                  />
                  {view.renderJob ? (
                    <ProgressBar
                      value={view.renderJob.progressPct}
                      label={`${view.renderJob.progressPct}%`}
                      className="mt-3"
                    />
                  ) : (
                    <div className="mt-3 text-[11px] leading-relaxed text-muted">
                      No render job queued — output rendering arrives with desktop/12-film-davinci.
                    </div>
                  )}
                </Card>
              </div>

              <Card title="Subtitles" subtitle={`${view.subtitles.length} tracks`} bodyClassName="p-0">
                <DataTable
                  columns={subtitleColumns}
                  rows={view.subtitles}
                  rowKey={(row) => row.id}
                  empty={
                    <div className="p-3.5">
                      <EmptyState
                        icon="message"
                        title="No subtitle tracks"
                        description="No subtitle tracks exist for this film yet."
                      />
                    </div>
                  }
                />
              </Card>
            </div>
          );
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}
