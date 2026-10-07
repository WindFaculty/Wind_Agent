import { useState } from "react";
import type { ReviewView } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  Badge,
  DataTable,
  EmptyState,
  PageHeader,
  Select,
  type Column,
} from "../../../shared/ui";
import { ageFromMs } from "../components/core/bits";
import {
  ReviewItemStateBadge,
  ReviewerStateBadge,
  REVIEW_STATUS_TONE,
} from "../components/production/ProductionBits";
import { useFilmSelection } from "../state";

const STATE_OPTIONS = [
  { label: "All states", value: "all" },
  { label: "Open", value: "open" },
  { label: "Resolved", value: "resolved" },
  { label: "Changes requested", value: "changes_requested" },
];

type ReviewItem = ReviewView["items"][number];

export function ReviewPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_review_get", { query: { filmId } });
  const [state, setState] = useState("all");

  const itemColumns: Column<ReviewItem>[] = [
    {
      key: "item",
      header: "Item",
      render: (item) => <span className="text-[12px] text-text">{item.label}</span>,
    },
    {
      key: "stage",
      header: "Stage",
      width: "140px",
      render: (item) => <span className="font-mono text-[10.5px] text-muted">{item.stageKey}</span>,
    },
    {
      key: "state",
      header: "State",
      width: "160px",
      render: (item) => <ReviewItemStateBadge state={item.state} />,
    },
    {
      key: "note",
      header: "Note",
      render: (item) =>
        item.note ? (
          <span className="text-[11.5px] text-muted">{item.note}</span>
        ) : (
          <span className="text-subtle">—</span>
        ),
    },
  ];

  return (
    <PageContainer wide>
      <PageHeader title="Review" description="Approval state, reviewers and open review items." />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(view: ReviewView) =>
          view.status === "not_started" && view.reviewers.length === 0 && view.items.length === 0
        }
        empty={
          <EmptyState
            icon="check-circle"
            title="Review not started"
            description="No review has been opened for this film."
          />
        }
      >
        {(view: ReviewView) => {
          const filtered = view.items.filter((item) => state === "all" || item.state === state);
          return (
            <div className="flex flex-col gap-5">
              <div className="flex flex-wrap items-center gap-3 rounded-lg border border-line bg-surface-2 px-4 py-3">
                <Badge tone={REVIEW_STATUS_TONE[view.status]}>{view.status}</Badge>
                <span className="text-xs text-muted">
                  Review state for this episode · updated {ageFromMs(view.updatedAt)}
                </span>
              </div>

              {view.reviewers.length > 0 ? (
                <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                  {view.reviewers.map((reviewer) => (
                    <article
                      key={reviewer.name}
                      className="rounded-lg border border-line bg-surface-1 px-3.5 py-3"
                    >
                      <div className="flex items-center gap-2">
                        <span className="min-w-0 flex-1 truncate text-[13px] font-semibold text-heading">
                          {reviewer.name}
                        </span>
                        <ReviewerStateBadge state={reviewer.state} />
                      </div>
                      <div className="mt-0.5 text-[11px] text-muted">{reviewer.role}</div>
                      {reviewer.note ? (
                        <p className="mt-2 text-[11.5px] leading-relaxed text-muted">{reviewer.note}</p>
                      ) : null}
                    </article>
                  ))}
                </div>
              ) : null}

              <div className="flex flex-col gap-3">
                <div className="flex flex-wrap items-center gap-2">
                  <Select
                    aria-label="Filter by state"
                    value={state}
                    onChange={(event) => setState(event.target.value)}
                    options={STATE_OPTIONS}
                    className="w-52"
                  />
                  <span className="font-mono text-[10px] text-subtle">
                    {filtered.length}/{view.items.length} items
                  </span>
                </div>

                <DataTable
                  columns={itemColumns}
                  rows={filtered}
                  rowKey={(item) => item.id}
                  empty={
                    <EmptyState
                      icon="check-circle"
                      title="No review items match"
                      description="Adjust the state filter."
                    />
                  }
                />
              </div>
            </div>
          );
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}
