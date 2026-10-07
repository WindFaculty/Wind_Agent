import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { StoryDoc } from "../../../shared/types/film";
import { desktopQueryKey, useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { pushToast } from "../../../shared/state/uiStore";
import {
  AsyncBoundary,
  Button,
  Card,
  EmptyState,
  PageHeader,
  TextArea,
} from "../../../shared/ui";
import { ageFromMs, Chip, DocStateBadge } from "../components/core/bits";
import { useFilmSelection } from "../state";

export function StoryPage() {
  const filmId = useFilmSelection();
  const queryClient = useQueryClient();
  const query = useDesktopQuery("film_story_get", { query: { filmId } });
  const save = useDesktopCommand("film_story_save");
  const [draft, setDraft] = useState<StoryDoc | null>(null);

  const startEdit = (doc: StoryDoc) => setDraft(structuredClone(doc));

  const commit = () => {
    if (!draft) return;
    save.mutate(
      { query: { filmId, doc: { ...draft, updatedAt: Date.now() } } },
      {
        onSuccess: () => {
          setDraft(null);
          pushToast("Story saved", "ok");
        },
        onError: (error) => pushToast(error.message, "bad"),
        onSettled: () => {
          void queryClient.invalidateQueries({ queryKey: desktopQueryKey("film_story_get", { query: { filmId } }) });
        },
      },
    );
  };

  return (
    <PageContainer>
      <PageHeader
        title="Story"
        description="Logline, synopsis, themes and beats for this episode."
        actions={
          draft ? (
            <>
              <Button disabled={save.isPending} onClick={() => setDraft(null)}>
                Cancel
              </Button>
              <Button variant="primary" loading={save.isPending} onClick={commit}>
                Save story
              </Button>
            </>
          ) : null
        }
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
      >
        {(doc: StoryDoc) => {
          const view = draft ?? doc;
          const editing = draft !== null;
          return (
            <div className="flex flex-col gap-4">
              <Card
                title="Logline"
                actions={
                  !editing ? (
                    <Button size="sm" icon="edit" onClick={() => startEdit(doc)}>
                      Edit
                    </Button>
                  ) : null
                }
              >
                <p className="text-[13px] leading-relaxed text-heading">{view.logline}</p>
                <div className="mt-1 text-[10.5px] text-subtle">updated {ageFromMs(doc.updatedAt)}</div>
              </Card>

              <Card title="Synopsis">
                {editing ? (
                  <TextArea
                    id="film-story-synopsis"
                    label="Synopsis"
                    rows={6}
                    value={view.synopsis}
                    onChange={(event) => setDraft({ ...view, synopsis: event.target.value })}
                  />
                ) : (
                  <p className="text-[12.5px] leading-relaxed text-text">{view.synopsis}</p>
                )}
                <div className="mt-2 text-[10.5px] text-subtle">updated {ageFromMs(doc.updatedAt)}</div>
              </Card>

              <Card title="Themes">
                <div className="flex flex-wrap gap-1.5">
                  {view.themes.map((theme) => (
                    <Chip key={theme}>{theme}</Chip>
                  ))}
                </div>
                <div className="mt-2 text-[10.5px] text-subtle">updated {ageFromMs(doc.updatedAt)}</div>
              </Card>

              <Card title="Beats" subtitle={`${view.beats.length} beats`} bodyClassName="p-0">
                {view.beats.length === 0 ? (
                  <div className="p-3.5">
                    <EmptyState icon="book" title="No beats yet" description="The Writer agent has not produced beats." />
                  </div>
                ) : (
                  <ol className="flex flex-col">
                    {view.beats.map((beat, index) => (
                      <li
                        key={beat.id}
                        className="flex flex-col gap-1.5 border-b border-line/60 px-3.5 py-2.5 last:border-b-0"
                      >
                        <div className="flex items-center gap-2">
                          <span className="font-mono text-[10px] text-subtle">B{index + 1}</span>
                          <span className="min-w-0 flex-1 truncate text-[12.5px] font-semibold text-heading">
                            {beat.title}
                          </span>
                          <DocStateBadge state={beat.state} />
                        </div>
                        {editing ? (
                          <TextArea
                            aria-label={`Beat ${index + 1} text`}
                            rows={3}
                            value={beat.text}
                            onChange={(event) =>
                              setDraft({
                                ...view,
                                beats: view.beats.map((item) =>
                                  item.id === beat.id ? { ...item, text: event.target.value } : item,
                                ),
                              })
                            }
                          />
                        ) : (
                          <p className="text-[12px] leading-relaxed text-text">{beat.text}</p>
                        )}
                        <div className="text-[10.5px] text-subtle">updated {ageFromMs(beat.at)}</div>
                      </li>
                    ))}
                  </ol>
                )}
              </Card>
            </div>
          );
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}
