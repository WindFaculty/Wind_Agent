import type { PipelineStage } from "../../../../shared/types/film";
import { Badge, Button, Icon, IconButton, Tooltip } from "../../../../shared/ui";
import { ageFromMs, Chip, ReviewBadge, StageStateBadge } from "./bits";

interface StageCardProps {
  stage: PipelineStage;
  index: number;
  total: number;
  dependencyLabels: Map<string, string>;
  busy: boolean;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onAssign: () => void;
  onRetry: () => void;
  onRequestRevision: () => void;
  onAdvance: () => void;
  onRemove: () => void;
}

/** One ordered pipeline stage plus every Director operation it accepts. */
export function StageCard({
  stage,
  index,
  total,
  dependencyLabels,
  busy,
  onMoveUp,
  onMoveDown,
  onAssign,
  onRetry,
  onRequestRevision,
  onAdvance,
  onRemove,
}: StageCardProps) {
  return (
    <section
      data-testid={`stage-card-${stage.id}`}
      className="rounded-lg border border-line bg-surface-1"
    >
      <header className="flex flex-wrap items-center gap-2 border-b border-line px-3.5 py-2.5">
        <span className="font-mono text-[10px] text-subtle">#{index + 1}</span>
        <h3 className="min-w-0 flex-1 truncate text-[13px] font-semibold text-heading">{stage.label}</h3>
        <Badge tone="neutral">{stage.key}</Badge>
        <StageStateBadge state={stage.state} />
        {stage.retryCount > 0 ? <Badge tone="warn">retry ×{stage.retryCount}</Badge> : null}
        <ReviewBadge review={stage.review} />
        <span className="flex items-center gap-1">
          <IconButton
            icon="arrow-up"
            label={`Move ${stage.label} up`}
            disabled={busy || index === 0}
            onClick={onMoveUp}
          />
          <IconButton
            icon="arrow-down"
            label={`Move ${stage.label} down`}
            disabled={busy || index === total - 1}
            onClick={onMoveDown}
          />
        </span>
      </header>

      <div className="flex flex-col gap-2 px-3.5 py-2.5">
        <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted">
          <span className="inline-flex items-center gap-1">
            <Icon name="user" size={12} className="text-subtle" />
            {stage.agentName ?? "unassigned"}
          </span>
          <span className="text-subtle">·</span>
          <Tooltip
            content={
              stage.outputs.length > 0
                ? stage.outputs.map((artifact) => `${artifact.label} (v${artifact.version})`).join(", ")
                : "no outputs yet"
            }
          >
            <span>
              in {stage.inputs.length} · out {stage.outputs.length}
            </span>
          </Tooltip>
          <span className="text-subtle">·</span>
          <span>updated {ageFromMs(stage.updatedAt)}</span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <span className="font-mono text-[10px] uppercase tracking-wider text-subtle">depends on</span>
          {stage.dependencies.length === 0 ? (
            <span className="text-[11px] text-subtle">none</span>
          ) : (
            stage.dependencies.map((dependency) => (
              <Chip key={dependency}>{dependencyLabels.get(dependency) ?? dependency}</Chip>
            ))
          )}
        </div>

        {stage.review.note ? (
          <div className="text-[11px] italic leading-snug text-muted">“{stage.review.note}”</div>
        ) : null}

        <div className="mt-0.5 flex flex-wrap items-center gap-1.5">
          <Button size="sm" icon="user" disabled={busy} onClick={onAssign}>
            Assign
          </Button>
          <Button size="sm" icon="refresh" disabled={busy} onClick={onRetry}>
            Retry
          </Button>
          <Button size="sm" icon="edit" disabled={busy} onClick={onRequestRevision}>
            Revision
          </Button>
          <Button size="sm" icon="arrow-right" disabled={busy} onClick={onAdvance}>
            Advance
          </Button>
          <Button size="sm" variant="danger" icon="trash" disabled={busy} onClick={onRemove}>
            Remove
          </Button>
        </div>
      </div>
    </section>
  );
}
