import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { ScriptDoc, ScriptScene } from "../../../shared/types/film";
import { desktopQueryKey, useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { pushToast } from "../../../shared/state/uiStore";
import { AsyncBoundary, Button, EmptyState, Icon, PageHeader, TextArea } from "../../../shared/ui";
import { cx } from "../../../shared/lib/cx";
import { ageFromMs } from "../components/core/bits";
import { useFilmSelection } from "../state";

export function ScriptPage() {
  const filmId = useFilmSelection();
  const queryClient = useQueryClient();
  const query = useDesktopQuery("film_script_get", { query: { filmId } });
  const save = useDesktopCommand("film_script_save");

  const [openId, setOpenId] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState("");

  const commit = (doc: ScriptDoc, sceneId: string) => {
    save.mutate(
      {
        query: {
          filmId,
          doc: {
            ...doc,
            scenes: doc.scenes.map((scene) =>
              scene.id === sceneId ? { ...scene, description: draft, updatedAt: Date.now() } : scene,
            ),
            updatedAt: Date.now(),
          },
        },
      },
      {
        onSuccess: () => {
          setEditingId(null);
          pushToast("Scene saved", "ok");
        },
        onError: (error) => pushToast(error.message, "bad"),
        onSettled: () => {
          void queryClient.invalidateQueries({ queryKey: desktopQueryKey("film_script_get", { query: { filmId } }) });
        },
      },
    );
  };

  return (
    <PageContainer>
      <PageHeader
        title="Script"
        description="Scene-by-scene screenplay. Scene descriptions are editable; dialogue is read-only."
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(doc: ScriptDoc) => doc.scenes.length === 0}
        empty={
          <EmptyState
            icon="pen"
            title="No script yet"
            description="The Writer agent has not produced scenes for this film."
          />
        }
      >
        {(doc: ScriptDoc) => (
          <div className="flex flex-col gap-3">
            {doc.scenes.map((scene, sceneIndex) => (
              <SceneAccordion
                key={scene.id}
                scene={scene}
                index={sceneIndex}
                open={openId === scene.id}
                editing={editingId === scene.id}
                draft={draft}
                pending={save.isPending}
                onToggle={() => {
                  setOpenId(openId === scene.id ? null : scene.id);
                  setEditingId(null);
                }}
                onStartEdit={() => {
                  setOpenId(scene.id);
                  setEditingId(scene.id);
                  setDraft(scene.description);
                }}
                onCancel={() => setEditingId(null)}
                onDraftChange={setDraft}
                onSave={() => commit(doc, scene.id)}
              />
            ))}
            <div className="text-right font-mono text-[10px] text-subtle">script updated {ageFromMs(doc.updatedAt)}</div>
          </div>
        )}
      </AsyncBoundary>
    </PageContainer>
  );
}

function SceneAccordion({
  scene,
  index,
  open,
  editing,
  draft,
  pending,
  onToggle,
  onStartEdit,
  onCancel,
  onDraftChange,
  onSave,
}: {
  scene: ScriptScene;
  index: number;
  open: boolean;
  editing: boolean;
  draft: string;
  pending: boolean;
  onToggle: () => void;
  onStartEdit: () => void;
  onCancel: () => void;
  onDraftChange: (value: string) => void;
  onSave: () => void;
}) {
  return (
    <section className="rounded-lg border border-line bg-surface-1">
      <header className="flex items-center gap-2 px-3.5 py-2.5">
        <button
          type="button"
          onClick={onToggle}
          aria-expanded={open}
          className="flex min-w-0 flex-1 items-center gap-2 text-left"
        >
          <Icon name={open ? "chevron-down" : "chevron-right"} size={14} className="shrink-0 text-subtle" />
          <span className="font-mono text-[10px] text-subtle">{String(index + 1).padStart(2, "0")}</span>
          <span className="min-w-0 flex-1 truncate font-mono text-[12px] font-semibold uppercase tracking-wide text-heading">
            {scene.heading}
          </span>
          <span className="shrink-0 font-mono text-[10px] text-subtle">{scene.lines.length} lines</span>
        </button>
        {open && !editing ? (
          <Button size="sm" icon="edit" onClick={onStartEdit}>
            Edit description
          </Button>
        ) : null}
        {editing ? (
          <>
            <Button size="sm" onClick={onCancel} disabled={pending}>
              Cancel
            </Button>
            <Button size="sm" variant="primary" loading={pending} onClick={onSave}>
              Save scene
            </Button>
          </>
        ) : null}
      </header>

      {open ? (
        <div className="flex flex-col gap-4 border-t border-line px-3.5 py-3.5">
          {editing ? (
            <TextArea
              id={`film-scene-description-${scene.id}`}
              label="Scene description"
              rows={4}
              value={draft}
              onChange={(event) => onDraftChange(event.target.value)}
            />
          ) : (
            <p className="text-[12.5px] leading-relaxed text-text">{scene.description}</p>
          )}
          <div className="flex flex-col gap-4">
            {scene.lines.map((line) => (
              <div key={line.id} className="flex flex-col items-center gap-0.5">
                <div className="font-mono text-[11px] font-semibold uppercase tracking-[0.18em] text-heading">
                  {line.speaker}
                </div>
                {line.parenthetical ? (
                  <div className="font-mono text-[11px] italic text-muted">({line.parenthetical})</div>
                ) : null}
                <p className="max-w-xl text-center text-[12.5px] leading-relaxed text-text">{line.text}</p>
              </div>
            ))}
          </div>
          <div className={cx("text-[10.5px] text-subtle", editing && "opacity-70")}>
            scene updated {ageFromMs(scene.updatedAt)}
          </div>
        </div>
      ) : null}
    </section>
  );
}
