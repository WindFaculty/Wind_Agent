import { useState } from "react";
import type { Scene } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AssetThumbnail,
  AsyncBoundary,
  Drawer,
  EmptyState,
  Icon,
  Input,
  KV,
  PageHeader,
  Select,
} from "../../../shared/ui";
import { Chip } from "../components/core/bits";
import { SceneStatusBadge } from "../components/production/ProductionBits";
import { useFilmSelection } from "../state";

const STATUS_OPTIONS = [
  { label: "All statuses", value: "all" },
  { label: "Planned", value: "planned" },
  { label: "Ready", value: "ready" },
  { label: "Shooting", value: "shooting" },
  { label: "Done", value: "done" },
];

export function ScenesPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_scenes_list", { query: { filmId } });
  const [status, setStatus] = useState("all");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<Scene | null>(null);

  return (
    <PageContainer wide>
      <PageHeader
        title="Scenes"
        description="Scene breakdown for this episode, with the assets each scene pins."
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(scenes: Scene[]) => scenes.length === 0}
        empty={
          <EmptyState
            icon="layers"
            title="No scenes"
            description="No scene breakdown exists for this film yet."
          />
        }
      >
        {(scenes: Scene[]) => {
          const needle = search.trim().toLowerCase();
          const filtered = scenes.filter((scene) => {
            if (status !== "all" && scene.status !== status) return false;
            if (!needle) return true;
            return [scene.title, scene.slug, scene.description]
              .join(" ")
              .toLowerCase()
              .includes(needle);
          });

          return (
            <div className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center gap-2">
                <Select
                  aria-label="Filter by status"
                  value={status}
                  onChange={(event) => setStatus(event.target.value)}
                  options={STATUS_OPTIONS}
                  className="w-44"
                />
                <Input
                  icon="search"
                  aria-label="Search scenes"
                  placeholder="Search title, slug, description…"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  className="w-72"
                />
                <span className="font-mono text-[10px] text-subtle">
                  {filtered.length}/{scenes.length} scenes
                </span>
              </div>

              {filtered.length === 0 ? (
                <EmptyState
                  icon="search"
                  title="No scenes match"
                  description="Adjust the status filter or search text."
                />
              ) : (
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3">
                  {filtered.map((scene) => (
                    <button
                      key={scene.id}
                      type="button"
                      onClick={() => setSelected(scene)}
                      className="flex gap-3 rounded-lg border border-line bg-surface-1 p-3.5 text-left transition-colors hover:border-line-strong hover:bg-surface-2"
                    >
                      <AssetThumbnail type="image" src={scene.thumbnailUrl} name={scene.title} size={92} />
                      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                        <div className="flex items-center gap-2">
                          <span className="font-mono text-[10px] text-subtle">
                            SCENE {String(scene.index).padStart(2, "0")}
                          </span>
                          <span className="min-w-0 flex-1" />
                          <SceneStatusBadge status={scene.status} />
                        </div>
                        <div className="min-w-0">
                          <div className="truncate text-[13px] font-semibold text-heading">{scene.title}</div>
                          <div className="truncate font-mono text-[10.5px] text-subtle">{scene.slug}</div>
                        </div>
                        <p className="text-[11.5px] leading-relaxed text-muted">{scene.description}</p>
                        <div className="flex items-center gap-3 text-[11px] text-muted">
                          <span className="inline-flex min-w-0 items-center gap-1">
                            <Icon name="layers" size={11} className="shrink-0 text-subtle" />
                            <span className="truncate">{scene.location}</span>
                          </span>
                        </div>
                        <div className="flex items-center gap-3 text-[11px] text-muted">
                          <span>{scene.timeOfDay}</span>
                          <span>{scene.shots} shots</span>
                        </div>
                        {scene.assetIds.length > 0 ? (
                          <div className="flex flex-wrap gap-1.5">
                            {scene.assetIds.map((assetId) => (
                              <Chip key={assetId}>{assetId}</Chip>
                            ))}
                          </div>
                        ) : null}
                      </div>
                    </button>
                  ))}
                </div>
              )}
            </div>
          );
        }}
      </AsyncBoundary>

      <Drawer
        open={selected !== null}
        onClose={() => setSelected(null)}
        title={selected ? `Scene ${String(selected.index).padStart(2, "0")} — ${selected.title}` : "Scene"}
      >
        {selected ? (
          <div className="flex flex-col gap-4">
            <div className="flex justify-center">
              <AssetThumbnail type="image" src={selected.thumbnailUrl} name={selected.title} size={360} />
            </div>
            <KV
              rows={[
                { label: "Id", value: selected.id, mono: true },
                { label: "Slug", value: selected.slug, mono: true },
                { label: "Location", value: selected.location },
                { label: "Time of day", value: selected.timeOfDay },
                { label: "Shots", value: String(selected.shots) },
                { label: "Status", value: <SceneStatusBadge status={selected.status} /> },
              ]}
            />
            <div>
              <div className="mb-1.5 font-mono text-[10px] uppercase tracking-wider text-muted">Assets</div>
              {selected.assetIds.length > 0 ? (
                <div className="flex flex-wrap gap-1.5">
                  {selected.assetIds.map((assetId) => (
                    <Chip key={assetId}>{assetId}</Chip>
                  ))}
                </div>
              ) : (
                <span className="text-[11px] text-subtle">no assets pinned</span>
              )}
            </div>
            <p className="text-xs leading-relaxed text-muted">{selected.description}</p>
          </div>
        ) : null}
      </Drawer>
    </PageContainer>
  );
}
