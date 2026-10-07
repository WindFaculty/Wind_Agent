import { useState } from "react";
import { Link } from "react-router";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { useDesktopQuery } from "../../../shared/ipc/client";
import type { OutputStatus, ProjectOutput } from "../../../shared/types/projects";
import { AsyncBoundary, Badge, EmptyState, PageHeader, ReadingValue, Select, Skeleton } from "../../../shared/ui";
import {
  OUTPUT_STATUS_OPTIONS,
  formatBytes,
  formatDurationSec,
  relativeAgeMs,
  sizeReading,
  statusTone,
} from "../format";

type StatusFilter = OutputStatus | "all";
type SortKey = "date" | "size";

const SORT_OPTIONS = [
  { label: "Newest first", value: "date" },
  { label: "Largest first", value: "size" },
];

/**
 * Projects is the final-output catalog (`wind_agent_v1.md` section 13) — never
 * a place for intermediate renders. Filtering and sorting are client-side
 * because the list command carries no query.
 */
export function ProjectsPage() {
  const query = useDesktopQuery("projects_outputs_list", undefined);
  const [status, setStatus] = useState<StatusFilter>("all");
  const [sort, setSort] = useState<SortKey>("date");

  return (
    <PageContainer wide>
      <PageHeader
        title="Projects"
        description="Final outputs only — every render, export and delivery artifact in one catalog."
      />

      <div className="flex flex-wrap items-end gap-2">
        <Select
          aria-label="Filter by status"
          value={status}
          onChange={(event) => setStatus(event.target.value as StatusFilter)}
          options={OUTPUT_STATUS_OPTIONS}
          className="w-40"
        />
        <Select
          aria-label="Sort outputs"
          value={sort}
          onChange={(event) => setSort(event.target.value as SortKey)}
          options={SORT_OPTIONS}
          className="w-40"
        />
      </div>

      <AsyncBoundary
        query={query}
        isEmpty={(outputs) => outputs.length === 0}
        empty={
          <EmptyState
            icon="projects"
            title={status === "all" ? "No outputs yet" : "No outputs with this status"}
            description="Rendered, exported and failed outputs appear here once the film pipeline produces them."
          />
        }
        skeleton={<Skeleton variant="card" count={3} />}
      >
        {(outputs) => {
          const visible = outputs
            .filter((item) => status === "all" || item.status === status)
            .sort((a, b) => (sort === "size" ? (b.sizeBytes ?? -1) - (a.sizeBytes ?? -1) : b.renderedAt - a.renderedAt));
          if (visible.length === 0) {
            return (
              <EmptyState
                icon="filter"
                title="No outputs match this filter"
                description="Change the status filter to see the rest of the catalog."
              />
            );
          }
          return (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3" data-testid="output-grid">
              {visible.map((output) => (
                <OutputCard key={output.id} output={output} />
              ))}
            </div>
          );
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}

function OutputCard({ output }: { output: ProjectOutput }) {
  return (
    <Link
      to={`/projects/${output.id}`}
      data-testid="output-card"
      className="flex flex-col gap-2.5 rounded-lg border border-line bg-surface-1 p-3 transition-colors hover:border-line-strong hover:bg-surface-2"
    >
      <div className="flex aspect-video w-full items-center justify-center overflow-hidden rounded border border-line bg-surface-3">
        {output.posterUrl ? (
          <img src={output.posterUrl} alt="" className="h-full w-full object-cover" />
        ) : (
          <span className="font-mono text-[10px] text-subtle">
            {output.width}×{output.height}
          </span>
        )}
      </div>
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <div className="truncate text-[13px] font-medium text-heading">{output.title}</div>
          <div className="mt-0.5 truncate text-[11px] text-muted">
            {output.episode ? `${output.episode} · ` : ""}
            {formatDurationSec(output.durationSec)} · {output.width}×{output.height}
          </div>
        </div>
        <Badge tone={statusTone(output.status)} dot>
          {output.status}
        </Badge>
      </div>
      <div className="flex items-center justify-between gap-2 border-t border-line pt-2 text-[10.5px] text-subtle">
        <span className="font-mono">
          v{output.version} · {output.container.toUpperCase()}
        </span>
        <span className="flex items-center gap-2">
          <ReadingValue value={sizeReading(output.sizeBytes)} render={formatBytes} />
          <span>{relativeAgeMs(output.renderedAt)}</span>
        </span>
      </div>
    </Link>
  );
}
