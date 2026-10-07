/**
 * Small presentation helpers shared by the film-core pages. One badge per
 * domain state keeps the colour mapping from drifting between pages.
 */
import { relativeAge } from "../../../../lib/format";
import type { ToneName } from "../../../../shared/types/common";
import type { Character, PipelineStageState, ReviewState } from "../../../../shared/types/film";
import { Badge, Tooltip } from "../../../../shared/ui";

const STAGE_STATE_TONE: Record<PipelineStageState, ToneName> = {
  PENDING: "neutral",
  READY: "info",
  RUNNING: "accent",
  REVIEW: "warn",
  DONE: "ok",
  FAILED: "bad",
  SKIPPED: "neutral",
};

export function StageStateBadge({ state }: { state: PipelineStageState }) {
  return <Badge tone={STAGE_STATE_TONE[state]}>{state}</Badge>;
}

export function ReviewBadge({ review }: { review: ReviewState }) {
  if (review.status === "none") return null;
  const tone: ToneName =
    review.status === "approved" ? "ok" : review.status === "revision_requested" ? "bad" : "info";
  const label = review.status === "revision_requested" ? "revise" : review.status;
  const badge = <Badge tone={tone}>{label}</Badge>;
  return review.note ? <Tooltip content={review.note}>{badge}</Tooltip> : badge;
}

export function DocStateBadge({ state }: { state: "draft" | "approved" }) {
  return <Badge tone={state === "approved" ? "ok" : "warn"}>{state}</Badge>;
}

const ROLE_TONE: Record<Character["role"], ToneName> = {
  lead: "accent",
  supporting: "info",
  extra: "neutral",
};

export function RoleBadge({ role }: { role: Character["role"] }) {
  return <Badge tone={ROLE_TONE[role]}>{role}</Badge>;
}

const RUN_STATUS_TONE: Record<string, ToneName> = {
  idle: "neutral",
  rendering: "accent",
  editing: "accent",
  done: "ok",
  failed: "bad",
};

export function RunStatusBadge({ status }: { status: string }) {
  return <Badge tone={RUN_STATUS_TONE[status] ?? "neutral"}>{status}</Badge>;
}

/** `1320` -> `22m`; `1350` -> `22m 30s`. */
export function formatDuration(totalSec: number): string {
  const minutes = Math.floor(totalSec / 60);
  const seconds = Math.round(totalSec % 60);
  return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
}

/** DTO timestamps are Unix milliseconds; `relativeAge` reads Unix seconds. */
export function ageFromMs(ms: number): string {
  return relativeAge(String(Math.floor(ms / 1000)));
}

export function Chip({ children }: { children: string }) {
  return (
    <span className="inline-flex shrink-0 items-center rounded-full border border-line bg-surface-2 px-2 py-0.5 font-mono text-[10px] text-muted">
      {children}
    </span>
  );
}
