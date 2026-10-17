import { useQueryClient } from "@tanstack/react-query";
import type { EditView } from "../../../shared/types/film";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  Button,
  Card,
  DataTable,
  EmptyState,
  Icon,
  KV,
  PageHeader,
  ProgressBar,
  Tooltip,
  type Column,
} from "../../../shared/ui";
import {
  ColorStatusBadge,
  UnavailablePanel,
} from "../components/production/ProductionBits";
import { TimelineTracks } from "../components/production/TimelineTracks";
import { useFilmSelection } from "../state";

const SUBMIT_LABEL = "Send to DaVinci";
const DAVINCI_FALLBACK = "No usable DaVinci Resolve edit lane was detected on this machine.";

type SubtitleRow = EditView["subtitles"][number];

export function EditPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_edit_get", { query: { filmId } });
  const queryClient = useQueryClient();
  const submit = useDesktopCommand("film_edit_submit");

  const send = () => {
    submit.mutate(
      { query: { filmId } },
      {
        onSuccess: () => {
          void queryClient.invalidateQueries({ queryKey: ["film_edit_get"] });
        },
      },
    );
  };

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
        description="Cut assembly, transitions and subtitle tracks, submitted to DaVinci Resolve through its scripting, bridge or EDL handoff lane."
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
      >
        {(view: EditView) => {
          const clipCount = view.timeline.reduce((sum, track) => sum + track.clips.length, 0);
          const available = view.toolStatus === "available";
          return (
            <div className="flex flex-col gap-5">
              {available ? (
                <div className="flex items-center gap-2 rounded-lg border border-line bg-surface-2 px-4 py-3 text-xs text-muted">
                  <Icon name="video" size={15} className="text-accent" />
                  <span className="min-w-0 flex-1">
                    edit tool: <span className="font-mono text-[11px] text-text">{view.tool}</span>
                    {" · "}status: <span className="font-mono text-[11px] text-text">{view.toolStatus}</span>
                    {view.toolMessage ? <span> — {view.toolMessage}</span> : null}
                  </span>
                  <Button size="sm" variant="primary" icon="wand" onClick={send} loading={submit.isPending}>
                    {SUBMIT_LABEL}
                  </Button>
                </div>
              ) : (
                <div className="flex flex-col gap-2">
                  <UnavailablePanel
                    title="DAVINCI UNAVAILABLE"
                    message={view.toolMessage ?? DAVINCI_FALLBACK}
                    hint={`edit tool: ${view.tool} · tool status: ${view.toolStatus}`}
                  />
                  <Tooltip content={view.toolMessage ?? DAVINCI_FALLBACK}>
                    <Button size="sm" icon="wand" disabled className="self-start">
                      {SUBMIT_LABEL}
                    </Button>
                  </Tooltip>
                </div>
              )}

              {submit.isError ? (
                <div role="alert" className="rounded-lg border border-bad/40 bg-bad-soft px-4 py-3 text-xs text-bad">
                  {submit.error.message}
                </div>
              ) : null}

              <Card title="Timeline" subtitle={`${view.timeline.length} tracks · ${clipCount} clips`}>
                {view.timeline.length === 0 ? (
                  <EmptyState
                    icon="video"
                    title="No timeline"
                    description="No cut has been submitted for this film yet."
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

                <Card title="Color" subtitle="grade and output">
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
                    <>
                      <ProgressBar
                        value={view.renderJob.progressPct}
                        label={`${view.renderJob.progressPct}%`}
                        className="mt-3"
                      />
                      {view.renderJob.outputLocation ? (
                        <div className="mt-3 flex items-start gap-2 text-[11px] leading-relaxed text-muted">
                          <Icon name="download" size={12} className="mt-0.5 shrink-0 text-subtle" />
                          <span>
                            output:{" "}
                            <span className="break-all font-mono text-[10.5px] text-text">
                              {view.renderJob.outputLocation}
                            </span>
                          </span>
                        </div>
                      ) : (
                        <div className="mt-3 text-[11px] leading-relaxed text-muted">
                          The lane produced no output location — check the job message.
                        </div>
                      )}
                    </>
                  ) : (
                    <div className="mt-3 text-[11px] leading-relaxed text-muted">
                      No edit job submitted — the cut has not been handed to Resolve yet.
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
