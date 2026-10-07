/**
 * Production-tab presentation helpers: one badge per domain state plus the
 * explicit unavailability panel. The Foundation production pages are read-only,
 * so what is not wired is stated instead of faked.
 */
import { Link } from "react-router";
import type { ToneName } from "../../../../shared/types/common";
import type { EditView, ReviewView, Scene, ShotStatus } from "../../../../shared/types/film";
import { Badge, Button, Icon, Tooltip, type IconName } from "../../../../shared/ui";

const SCENE_STATUS_TONE: Record<Scene["status"], ToneName> = {
  planned: "neutral",
  ready: "info",
  shooting: "accent",
  done: "ok",
};

export function SceneStatusBadge({ status }: { status: Scene["status"] }) {
  return <Badge tone={SCENE_STATUS_TONE[status]}>{status}</Badge>;
}

const SHOT_STATUS_TONE: Record<ShotStatus, ToneName> = {
  planned: "neutral",
  ready: "info",
  rendering: "accent",
  rendered: "ok",
  failed: "bad",
};

export function ShotStatusBadge({ status }: { status: ShotStatus }) {
  return <Badge tone={SHOT_STATUS_TONE[status]}>{status}</Badge>;
}

export type QueueState = "queued" | "rendering" | "done" | "failed";

const QUEUE_STATE_TONE: Record<QueueState, ToneName> = {
  queued: "neutral",
  rendering: "accent",
  done: "ok",
  failed: "bad",
};

export function queueTone(state: QueueState): ToneName {
  return QUEUE_STATE_TONE[state];
}

export function QueueStateBadge({ state }: { state: QueueState }) {
  return <Badge tone={QUEUE_STATE_TONE[state]}>{state}</Badge>;
}

export function TakeResultBadge({ ok }: { ok: boolean }) {
  return <Badge tone={ok ? "ok" : "bad"}>{ok ? "ok" : "failed"}</Badge>;
}

export const REVIEW_STATUS_TONE: Record<ReviewView["status"], ToneName> = {
  not_started: "neutral",
  in_review: "info",
  changes_requested: "warn",
  approved: "ok",
};

export function ReviewStatusBadge({ status }: { status: ReviewView["status"] }) {
  return <Badge tone={REVIEW_STATUS_TONE[status]}>{status}</Badge>;
}

const REVIEWER_STATE_TONE: Record<ReviewView["reviewers"][number]["state"], ToneName> = {
  pending: "neutral",
  approved: "ok",
  changes_requested: "bad",
};

export function ReviewerStateBadge({ state }: { state: ReviewView["reviewers"][number]["state"] }) {
  return <Badge tone={REVIEWER_STATE_TONE[state]}>{state}</Badge>;
}

const REVIEW_ITEM_TONE: Record<ReviewView["items"][number]["state"], ToneName> = {
  open: "info",
  resolved: "ok",
  changes_requested: "warn",
};

export function ReviewItemStateBadge({ state }: { state: ReviewView["items"][number]["state"] }) {
  return <Badge tone={REVIEW_ITEM_TONE[state]}>{state}</Badge>;
}

const COLOR_STATUS_TONE: Record<EditView["colorStatus"], ToneName> = {
  not_started: "neutral",
  in_progress: "accent",
  done: "ok",
};

export function ColorStatusBadge({ status }: { status: EditView["colorStatus"] }) {
  return <Badge tone={COLOR_STATUS_TONE[status]}>{status}</Badge>;
}

/**
 * An engine/tool that is not wired is a warning the page must state, not an
 * error to retry and not a capability to fake.
 */
export function UnavailablePanel({ title, message, hint }: { title: string; message: string; hint?: string }) {
  return (
    <div className="flex flex-col gap-1.5 rounded-lg border border-warn/40 bg-warn-soft px-4 py-3" role="alert">
      <div className="flex items-center gap-2 text-[13px] font-semibold text-warn">
        <Icon name="alert" size={15} />
        {title}
      </div>
      <div className="text-xs leading-relaxed text-text">{message}</div>
      {hint ? <div className="text-[11px] leading-relaxed text-muted">{hint}</div> : null}
    </div>
  );
}

/** A Foundation placeholder action: disabled, with the owning branch named. */
export function DisabledAction({ label, reason, icon }: { label: string; reason: string; icon?: IconName }) {
  return (
    <Tooltip content={reason}>
      <Button size="sm" icon={icon} disabled>
        {label}
      </Button>
    </Tooltip>
  );
}

/** `1_480_000_000` -> `1.4 GB`; null stays unknown, never `0 B`. */
export function formatBytes(bytes: number | null): string {
  if (bytes == null) return "unknown";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const rounded = unit === 0 || value >= 10 ? Math.round(value) : Math.round(value * 10) / 10;
  return `${rounded} ${units[unit]}`;
}

/** Asset ids from `OWNERSHIP.md` section 3 that resolve to an `/assets/<id>` page. */
export const ASSET_CANON_IDS: readonly string[] = [
  "asset-hero-mika",
  "asset-prop-obsidian-key",
  "asset-env-ceres-station",
  "asset-model-ceres-cockpit",
  "asset-mat-glass-hud",
  "asset-tex-hull-panel",
  "asset-img-storyboard-014",
  "asset-vid-shot-042-take3",
  "asset-aud-score-orbital",
];

export function isAssetCanonId(id: string): boolean {
  return ASSET_CANON_IDS.includes(id);
}

export function AssetIdLink({ assetId }: { assetId: string }) {
  if (!isAssetCanonId(assetId)) {
    return <span className="font-mono text-[10.5px] text-subtle">{assetId}</span>;
  }
  return (
    <Link
      to={`/assets/${encodeURIComponent(assetId)}`}
      className="inline-flex items-center gap-1 font-mono text-[10.5px] text-accent hover:underline"
    >
      <Icon name="link" size={11} />
      {assetId}
    </Link>
  );
}
