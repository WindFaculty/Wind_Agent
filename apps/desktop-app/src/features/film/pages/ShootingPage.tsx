import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { ShootingView } from "../../../shared/types/film";
import type { RecordingSegmentRecord } from "../../../shared/types/recording";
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
  Select,
  Tooltip,
  type Column,
} from "../../../shared/ui";
import { ageFromMs } from "../components/core/bits";
import {
  DisabledAction,
  formatBytes,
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
  const shotsQuery = useDesktopQuery("film_shots_list", { query: { filmId } });
  const pipelineQuery = useDesktopQuery("film_pipeline_get", { query: { filmId } });
  const capabilityQuery = useDesktopQuery("integration_status", undefined);

  const startRecording = useDesktopCommand("recording_start");
  const stopRecording = useDesktopCommand("recording_stop");
  const exportRecording = useDesktopCommand("recording_export");
  const attachArtifacts = useDesktopCommand("film_artifact_attach");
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

  const [shotId, setShotId] = useState("");
  const [recordingId, setRecordingId] = useState<string | null>(null);
  const [takeSegments, setTakeSegments] = useState<RecordingSegmentRecord[]>([]);
  const [takeError, setTakeError] = useState<string | null>(null);
  const [attachedCount, setAttachedCount] = useState<number | null>(null);

  const shots = shotsQuery.data ?? [];
  const shot = shots.find((candidate) => candidate.id === shotId);
  const shootingStageId = (pipelineQuery.data ?? []).find((stage) => stage.key === "shooting")?.id;

  // The capture capability state comes from the host: an unreadable or
  // unhealthy plugin is a stated reason, never a button that fails on click.
  const capture = capabilityQuery.data;
  const captureCapability = capture?.integrations.find(
    (entry) => entry.capability === "capture" || entry.integration_id === "capture",
  );
  const captureReason = !capture
    ? capabilityQuery.error
      ? `capture capability could not be read: ${capabilityQuery.error.message}`
      : null
    : !capture.available
      ? capture.note
      : !captureCapability
        ? "no capture capability is configured (config/integrations.toml)"
        : captureCapability.health === "Unavailable"
          ? (captureCapability.degraded_reason ?? "the capture plugin reported UNAVAILABLE")
          : null;
  const captureChecking = captureReason === null && !capture;
  const captureReady = captureReason === null && !captureChecking;
  const busy =
    startRecording.isPending ||
    stopRecording.isPending ||
    exportRecording.isPending ||
    attachArtifacts.isPending;

  async function recordTake() {
    setTakeError(null);
    setAttachedCount(null);
    setTakeSegments([]);
    try {
      const started = await startRecording.mutateAsync({
        query: { title: shot ? `${shot.label} — take` : "capture take" },
      });
      const id = started.output.recording_id;
      if (!id) {
        throw new Error("the capture plugin reported no recording id");
      }
      setRecordingId(id);
    } catch (error) {
      setTakeError(String(error));
    }
  }

  async function stopTake() {
    if (!recordingId) return;
    setTakeError(null);
    try {
      const stopped = await stopRecording.mutateAsync({ query: { recordingId } });
      const segments = stopped.segments ?? stopped.output.segment_records ?? [];
      setTakeSegments(segments);
      setRecordingId(null);
      if (segments.length === 0) {
        throw new Error("the recording produced no segment; nothing to attach");
      }
      const exported = await exportRecording.mutateAsync({
        query: {
          recordingId,
          exportId: `art-${recordingId}`,
          segmentIds: segments.map((segment) => segment.segment_id),
        },
      });
      if (!shootingStageId) {
        throw new Error("this film has no shooting stage to attach the take to");
      }
      await attachArtifacts.mutateAsync({
        query: {
          filmId,
          stageId: shootingStageId,
          artifacts: [
            {
              kind: "other",
              label: `${shot?.label ?? "take"} — ${segments.length} segment${
                segments.length === 1 ? "" : "s"
              }`,
              location:
                exported.output.path ??
                `capture://${recordingId}/${segments.map((segment) => segment.segment_id).join(",")}`,
              sizeBytes: exported.output.byte_len ?? null,
            },
          ],
        },
      });
      setAttachedCount(segments.length);
    } catch (error) {
      setTakeError(String(error));
    }
  }

  return (
    <PageContainer wide>
      <PageHeader
        title="Shooting"
        description="Record capture takes and render shots through the Unreal plugin."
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
              title="Record take"
              subtitle={
                recordingId
                  ? `recording ${recordingId}`
                  : takeSegments.length > 0
                    ? `${takeSegments.length} segment(s) captured`
                    : "screen capture through the capture plugin"
              }
            >
              <div className="flex flex-col gap-3">
                <div className="flex flex-wrap items-end gap-3">
                  <Select
                    id="take-shot"
                    label="Take shot"
                    options={[
                      { value: "", label: shots.length === 0 ? "No shots in this film" : "Select a shot…" },
                      ...shots.map((candidate) => ({
                        value: candidate.id,
                        label: `${candidate.label} (${candidate.status})`,
                      })),
                    ]}
                    value={shotId}
                    onChange={(event) => setShotId(event.target.value)}
                    disabled={shots.length === 0 || recordingId !== null}
                  />
                  {recordingId ? (
                    <Button variant="danger" size="sm" icon="stop" onClick={stopTake} loading={busy}>
                      Stop take
                    </Button>
                  ) : (
                    <Tooltip content={captureReason ?? "Select a shot and record a take"}>
                      <Button
                        variant="primary"
                        size="sm"
                        icon="clapper"
                        onClick={recordTake}
                        loading={busy}
                        disabled={!captureReady || !shotId || shots.length === 0}
                      >
                        Record take
                      </Button>
                    </Tooltip>
                  )}
                </div>

                {captureChecking ? (
                  <p className="text-[11.5px] text-muted">Checking the capture capability…</p>
                ) : null}
                {captureReason ? (
                  <UnavailablePanel
                    title="CAPTURE UNAVAILABLE"
                    message={captureReason}
                    hint="build the plugin (cargo build -p wind-capture --bins) and write its .sha256 sidecar; the host reports UNAVAILABLE rather than recording into nothing."
                  />
                ) : null}
                {takeError ? (
                  <div role="alert" className="rounded-lg border border-bad/40 bg-bad-soft px-3 py-2 text-xs text-bad">
                    {takeError}
                  </div>
                ) : null}
                {attachedCount !== null ? (
                  <p className="text-[11.5px] text-ok">
                    attached {attachedCount} artifact segment(s) to the shooting stage.
                  </p>
                ) : null}
                {takeSegments.length > 0 ? (
                  <div className="overflow-hidden rounded-md border border-line">
                    {takeSegments.map((segment) => (
                      <div
                        key={segment.segment_id}
                        className="flex items-center justify-between gap-3 border-b border-line px-3 py-1.5 text-[11.5px] last:border-b-0"
                      >
                        <span className="font-mono text-text">{segment.segment_id}</span>
                        <span className="text-muted">{segment.container}</span>
                        <span className="text-muted">{segment.time_span_ms} ms</span>
                        <span className="text-muted">{formatBytes(segment.byte_len)}</span>
                        <span className="text-muted">{segment.state.toLowerCase()}</span>
                      </div>
                    ))}
                  </div>
                ) : null}
              </div>
            </Card>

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
                      description="Completed renders and recorded capture takes appear here."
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
