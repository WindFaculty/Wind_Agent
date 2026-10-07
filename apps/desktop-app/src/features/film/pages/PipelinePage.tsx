import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { PipelineOperation, PipelineStage, StageKey } from "../../../shared/types/film";
import { desktopQueryKey, useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { pushToast } from "../../../shared/state/uiStore";
import {
  AsyncBoundary,
  Badge,
  Button,
  EmptyState,
  Field,
  Icon,
  Input,
  Modal,
  PageHeader,
  Select,
  TextArea,
} from "../../../shared/ui";
import { cx } from "../../../shared/lib/cx";
import { StageCard } from "../components/core/StageCard";
import { DirectorAgentRegistry, useFilmSelection } from "../state";

/**
 * The visual pipeline plus every Director operation
 * (`wind_agent_v1.md` section 29): add, remove, reorder, assign, retry,
 * request revision, advance. Each mutation returns the new stage list and both
 * the pipeline and project queries are invalidated.
 */
export function PipelinePage() {
  const filmId = useFilmSelection();
  const queryClient = useQueryClient();
  const pipelineQuery = useDesktopQuery("film_pipeline_get", { query: { filmId } });
  const mutation = useDesktopCommand("film_pipeline_update");

  const [addOpen, setAddOpen] = useState(false);
  const [removeTarget, setRemoveTarget] = useState<PipelineStage | null>(null);
  const [assignTarget, setAssignTarget] = useState<PipelineStage | null>(null);
  const [revisionTarget, setRevisionTarget] = useState<PipelineStage | null>(null);

  const busy = mutation.isPending;

  const run = (operation: PipelineOperation, message?: string) => {
    mutation.mutate(
      { query: { filmId, operation } },
      {
        onSuccess: () => {
          if (message) pushToast(message, "ok");
        },
        onError: (error) => pushToast(error.message, "bad"),
        onSettled: () => {
          void queryClient.invalidateQueries({
            queryKey: desktopQueryKey("film_pipeline_get", { query: { filmId } }),
          });
          void queryClient.invalidateQueries({
            queryKey: desktopQueryKey("film_project_get", { query: { filmId } }),
          });
        },
      },
    );
  };

  const stages = pipelineQuery.data ?? [];

  return (
    <PageContainer wide>
      <PageHeader
        title="Pipeline"
        description="Ordered production stages. Director operations mutate this list."
        actions={
          <>
            {busy ? <span className="text-[11px] text-muted">Applying…</span> : null}
            <Button icon="plus" disabled={busy} onClick={() => setAddOpen(true)}>
              Add stage
            </Button>
          </>
        }
      />

      <AsyncBoundary
        query={pipelineQuery}
        isEmpty={(list: PipelineStage[]) => list.length === 0}
        empty={
          <EmptyState
            icon="workflow"
            title="No pipeline stages"
            description="Add the first stage to start this film's pipeline."
            action={
              <Button icon="plus" onClick={() => setAddOpen(true)}>
                Add stage
              </Button>
            }
          />
        }
        skeleton={
          <div className="flex flex-col gap-3">
            {[0, 1, 2].map((index) => (
              <div key={index} className="h-28 animate-pulse rounded-lg bg-surface-3" />
            ))}
          </div>
        }
      >
        {(list: PipelineStage[]) => {
          const dependencyLabels = new Map(list.map((stage) => [stage.key, stage.label]));
          return (
            <div className="flex flex-col">
              {list.map((stage, index) => (
                <div key={stage.id}>
                  {index > 0 ? (
                    <div className="flex justify-center py-1 text-subtle">
                      <Icon name="arrow-down" size={14} />
                    </div>
                  ) : null}
                  <StageCard
                    stage={stage}
                    index={index}
                    total={list.length}
                    dependencyLabels={dependencyLabels}
                    busy={busy}
                    onMoveUp={() =>
                      run(
                        { kind: "reorder", stageId: stage.id, afterId: list[index - 2]?.id ?? null },
                        `Moved ${stage.label} up`,
                      )
                    }
                    onMoveDown={() =>
                      run(
                        { kind: "reorder", stageId: stage.id, afterId: list[index + 1]?.id ?? null },
                        `Moved ${stage.label} down`,
                      )
                    }
                    onAssign={() => setAssignTarget(stage)}
                    onRetry={() => run({ kind: "retry", stageId: stage.id }, `Retry queued for ${stage.label}`)}
                    onRequestRevision={() => setRevisionTarget(stage)}
                    onAdvance={() => run({ kind: "advance", stageId: stage.id }, `Advanced ${stage.label}`)}
                    onRemove={() => setRemoveTarget(stage)}
                  />
                </div>
              ))}
            </div>
          );
        }}
      </AsyncBoundary>

      {addOpen ? (
        <AddStageModal
          stages={stages}
          pending={busy}
          onClose={() => setAddOpen(false)}
          onSubmit={(stage, afterId) => {
            run({ kind: "add", afterId, stage }, `Added ${stage.label}`);
            setAddOpen(false);
          }}
        />
      ) : null}

      {assignTarget ? (
        <AssignAgentModal
          stage={assignTarget}
          pending={busy}
          onClose={() => setAssignTarget(null)}
          onAssign={(agentId) => {
            run(
              { kind: "assign", stageId: assignTarget.id, agentId },
              agentId ? `Assigned ${agentId}` : `Unassigned ${assignTarget.label}`,
            );
            setAssignTarget(null);
          }}
        />
      ) : null}

      {revisionTarget ? (
        <RevisionModal
          stage={revisionTarget}
          pending={busy}
          onClose={() => setRevisionTarget(null)}
          onSubmit={(note) => {
            run({ kind: "request_revision", stageId: revisionTarget.id, note }, `Revision requested for ${revisionTarget.label}`);
            setRevisionTarget(null);
          }}
        />
      ) : null}

      {removeTarget ? (
        <RemoveStageModal
          stage={removeTarget}
          pending={busy}
          onClose={() => setRemoveTarget(null)}
          onConfirm={() => {
            run({ kind: "remove", stageId: removeTarget.id }, `Removed ${removeTarget.label}`);
            setRemoveTarget(null);
          }}
        />
      ) : null}
    </PageContainer>
  );
}

function AddStageModal({
  stages,
  pending,
  onClose,
  onSubmit,
}: {
  stages: PipelineStage[];
  pending: boolean;
  onClose: () => void;
  onSubmit: (stage: { key: StageKey; label: string }, afterId: string | null) => void;
}) {
  const [key, setKey] = useState("");
  const [label, setLabel] = useState("");
  const [afterId, setAfterId] = useState(stages.at(-1)?.id ?? "");
  const valid = key.trim().length > 0 && label.trim().length > 0;

  return (
    <Modal
      open
      title="Add stage"
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            disabled={!valid || pending}
            onClick={() => onSubmit({ key: key.trim(), label: label.trim() }, afterId || null)}
          >
            Add stage
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <Field label="Stage key" htmlFor="film-stage-key" hint="Custom keys are allowed; the default pipeline uses well-known keys.">
          <Input
            id="film-stage-key"
            value={key}
            onChange={(event) => setKey(event.target.value)}
            placeholder="color_grade"
          />
        </Field>
        <Field label="Label" htmlFor="film-stage-label">
          <Input
            id="film-stage-label"
            value={label}
            onChange={(event) => setLabel(event.target.value)}
            placeholder="Color grade"
          />
        </Field>
        <Field label="Insert after" htmlFor="film-stage-after">
          <Select
            id="film-stage-after"
            value={afterId}
            onChange={(event) => setAfterId(event.target.value)}
            options={[
              { label: "— before first stage —", value: "" },
              ...stages.map((stage) => ({ label: stage.label, value: stage.id })),
            ]}
          />
        </Field>
      </div>
    </Modal>
  );
}

function AssignAgentModal({
  stage,
  pending,
  onClose,
  onAssign,
}: {
  stage: PipelineStage;
  pending: boolean;
  onClose: () => void;
  onAssign: (agentId: string | null) => void;
}) {
  return (
    <Modal open title={`Assign agent — ${stage.label}`} onClose={onClose}>
      <div className="flex flex-col gap-1.5">
        {DirectorAgentRegistry.map((agent) => {
          const active = agent.id === stage.agentId;
          return (
            <button
              key={agent.id}
              type="button"
              disabled={pending || active}
              onClick={() => onAssign(agent.id)}
              className={cx(
                "flex items-center gap-3 rounded-md border px-3 py-2 text-left transition-colors",
                active ? "border-accent/40 bg-accent-soft" : "border-line bg-surface-2 hover:bg-surface-3",
                pending && "opacity-50",
              )}
            >
              <Icon name="agent" size={14} className="shrink-0 text-muted" />
              <span className="min-w-0 flex-1">
                <span className="block text-[12px] font-medium text-heading">{agent.name}</span>
                <span className="block text-[11px] text-muted">{agent.role}</span>
              </span>
              {active ? <Badge tone="accent">assigned</Badge> : null}
            </button>
          );
        })}
        <Button variant="ghost" disabled={pending} className="mt-1 self-start" onClick={() => onAssign(null)}>
          Unassign
        </Button>
      </div>
    </Modal>
  );
}

function RevisionModal({
  stage,
  pending,
  onClose,
  onSubmit,
}: {
  stage: PipelineStage;
  pending: boolean;
  onClose: () => void;
  onSubmit: (note: string) => void;
}) {
  const [note, setNote] = useState("");
  return (
    <Modal
      open
      title={`Request revision — ${stage.label}`}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" disabled={note.trim().length === 0 || pending} onClick={() => onSubmit(note.trim())}>
            Request revision
          </Button>
        </>
      }
    >
      <Field label="Directive" htmlFor="film-revision-note" hint="The note is attached to the stage review state.">
        <TextArea
          id="film-revision-note"
          rows={4}
          value={note}
          onChange={(event) => setNote(event.target.value)}
          placeholder="Continuity on the airlock hatch is wrong in the last shot…"
        />
      </Field>
    </Modal>
  );
}

function RemoveStageModal({
  stage,
  pending,
  onClose,
  onConfirm,
}: {
  stage: PipelineStage;
  pending: boolean;
  onClose: () => void;
  onConfirm: () => void;
}) {
  return (
    <Modal
      open
      title="Remove stage"
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="danger" disabled={pending} onClick={onConfirm}>
            Remove stage
          </Button>
        </>
      }
    >
      <p className="text-[12.5px] leading-relaxed text-text">
        Remove <span className="font-semibold text-heading">{stage.label}</span> from the pipeline? Stages that
        depend on it keep their dependency keys.
      </p>
    </Modal>
  );
}
