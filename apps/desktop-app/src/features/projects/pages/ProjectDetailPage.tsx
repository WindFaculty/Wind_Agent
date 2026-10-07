import { useState } from "react";
import { Link, useParams } from "react-router";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { pushToast } from "../../../shared/state/uiStore";
import type { ExportRequest, ProjectOutputDetail } from "../../../shared/types/projects";
import {
  AsyncBoundary,
  Badge,
  Button,
  Card,
  Field,
  Icon,
  IconButton,
  KV,
  Modal,
  PageHeader,
  ReadingValue,
  Select,
  Skeleton,
  VideoPlayer,
} from "../../../shared/ui";
import { durationReading, formatBytes, formatDurationSec, relativeAgeMs, sizeReading, statusTone } from "../format";

const EXPORT_TARGETS = [
  { label: "Copy to export folder", value: "copy" },
  { label: "Reveal in file explorer", value: "reveal" },
  { label: "Transcode to delivery codec", value: "transcode" },
];

/**
 * Final-output detail (`wind_agent_v1.md` section 13): player, metadata, film
 * source, location and the two delivery actions. A null `videoUrl` renders the
 * honest "no render available" panel instead of a dead player.
 */
export function ProjectDetailPage() {
  const { outputId = "" } = useParams();
  const query = useDesktopQuery("projects_output_get", { query: { outputId } }, { enabled: Boolean(outputId) });

  return (
    <PageContainer wide>
      <PageHeader
        title="Output detail"
        crumbs={
          <Link to="/projects" className="inline-flex items-center gap-1 text-[11px] font-medium text-accent hover:underline">
            <Icon name="chevron-left" size={12} />
            Back to projects
          </Link>
        }
      />
      <AsyncBoundary query={query} errorTitle="Output not found" skeleton={<Skeleton count={5} />}>
        {(detail) => <OutputDetail detail={detail} />}
      </AsyncBoundary>
    </PageContainer>
  );
}

function OutputDetail({ detail }: { detail: ProjectOutputDetail }) {
  const openFolder = useDesktopCommand("projects_open_folder");
  const [exportOpen, setExportOpen] = useState(false);

  const reveal = () => {
    openFolder.mutate(
      { query: { outputId: detail.id } },
      {
        onSuccess: () => pushToast(`Opened ${detail.outputLocation}`, "ok"),
        onError: (error) => pushToast(`Could not open folder — ${error.message}`, "bad"),
      },
    );
  };

  const copyLocation = () => {
    void navigator.clipboard?.writeText(detail.outputLocation).catch(() => undefined);
    pushToast("Output location copied", "ok");
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <div className="min-w-0 flex-1">
          <div className="truncate text-[15px] font-semibold text-heading">{detail.title}</div>
          <div className="mt-0.5 text-[11px] text-muted">
            {detail.episode ?? "no episode"} · v{detail.version} · {detail.width}×{detail.height}
          </div>
        </div>
        <Badge tone={statusTone(detail.status)} dot>
          {detail.status}
        </Badge>
        <Button icon="folder" loading={openFolder.isPending} onClick={reveal}>
          Open folder
        </Button>
        <Button variant="primary" icon="download" onClick={() => setExportOpen(true)}>
          Export
        </Button>
      </div>

      <div className="grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <div className="flex min-w-0 flex-col gap-4">
          <VideoPlayer src={detail.videoUrl} poster={detail.posterUrl} label={detail.title} />
          <Card title="Metadata">
            <KV
              rows={[
                {
                  label: "Duration",
                  value: <ReadingValue value={durationReading(detail.durationSec)} render={formatDurationSec} />,
                },
                { label: "Resolution", value: `${detail.width} × ${detail.height}` },
                { label: "FPS", value: `${detail.fps} fps` },
                { label: "Container", value: detail.container.toUpperCase(), mono: true },
                {
                  label: "File size",
                  value: <ReadingValue value={sizeReading(detail.sizeBytes)} render={formatBytes} />,
                },
                { label: "Rendered", value: relativeAgeMs(detail.renderedAt) },
                { label: "Version", value: `v${detail.version}` },
                { label: "Created", value: relativeAgeMs(detail.createdAt) },
              ]}
            />
          </Card>
          {Object.keys(detail.metadata).length > 0 ? (
            <Card title="Render metadata">
              <KV rows={Object.entries(detail.metadata).map(([label, value]) => ({ label, value, mono: true }))} />
            </Card>
          ) : null}
        </div>

        <div className="flex min-w-0 flex-col gap-4">
          <Card title="Film source">
            {detail.filmId ? (
              <div className="flex flex-col gap-1.5">
                <Link
                  to={`/film?film=${encodeURIComponent(detail.filmId)}`}
                  className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-accent hover:underline"
                >
                  <Icon name="film" size={14} />
                  {detail.filmSourceTitle ?? detail.filmId}
                </Link>
                <div className="font-mono text-[10.5px] text-subtle">{detail.filmId}</div>
              </div>
            ) : (
              <div className="text-[11.5px] text-muted">Not linked to a film project.</div>
            )}
          </Card>

          <Card title="Output location">
            <div className="flex items-start gap-2">
              <code className="min-w-0 flex-1 break-all rounded-md border border-line bg-bg-subtle px-2 py-1.5 font-mono text-[11px] leading-relaxed text-text">
                {detail.outputLocation}
              </code>
              <IconButton icon="copy" label="Copy output location" onClick={copyLocation} />
            </div>
          </Card>

          {detail.status === "failed" ? (
            <Card title="Failure note">
              <div className="text-[11.5px] leading-relaxed text-bad">
                {detail.metadata.error ?? "The renderer failed without a recorded reason."}
              </div>
            </Card>
          ) : null}
        </div>
      </div>

      <ExportModal open={exportOpen} onClose={() => setExportOpen(false)} outputId={detail.id} />
    </div>
  );
}

function ExportModal({ open, onClose, outputId }: { open: boolean; onClose: () => void; outputId: string }) {
  const exportMutation = useDesktopCommand("projects_export");
  const [target, setTarget] = useState<ExportRequest["target"]>("copy");

  const submit = () => {
    exportMutation.mutate(
      { query: { outputId, target } },
      {
        onSuccess: (job) => {
          pushToast(`Export job ${job.jobId} queued (${target})`, "ok");
          onClose();
        },
        onError: (error) => pushToast(`Export failed — ${error.message}`, "bad"),
      },
    );
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      title="Export output"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" icon="download" loading={exportMutation.isPending} onClick={submit}>
            Export
          </Button>
        </>
      }
    >
      <Field label="Target" htmlFor="export-target" hint="Transcoding can take several minutes; the job runs on the host.">
        <Select
          id="export-target"
          value={target}
          onChange={(event) => setTarget(event.target.value as ExportRequest["target"])}
          options={EXPORT_TARGETS}
        />
      </Field>
    </Modal>
  );
}
