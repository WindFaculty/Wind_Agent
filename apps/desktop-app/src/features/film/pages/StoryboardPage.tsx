import { useState } from "react";
import type { StoryboardPanel } from "../../../shared/types/film";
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
import { DocStateBadge } from "../components/core/bits";
import { useFilmSelection } from "../state";

export function StoryboardPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_storyboard_list", { query: { filmId } });
  const [sceneId, setSceneId] = useState("all");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<StoryboardPanel | null>(null);

  return (
    <PageContainer wide>
      <PageHeader title="Storyboard" description="Panel grid for this episode. Click a panel to inspect it." />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(panels: StoryboardPanel[]) => panels.length === 0}
        empty={
          <EmptyState
            icon="grid"
            title="No storyboard panels"
            description="The Storyboarder agent has not produced panels for this film."
          />
        }
      >
        {(panels: StoryboardPanel[]) => {
          const sceneIds = [...new Set(panels.map((panel) => panel.sceneId))].sort();
          const needle = search.trim().toLowerCase();
          const filtered = panels.filter((panel) => {
            if (sceneId !== "all" && panel.sceneId !== sceneId) return false;
            if (!needle) return true;
            return [panel.caption, panel.camera, panel.notes, panel.sceneId]
              .join(" ")
              .toLowerCase()
              .includes(needle);
          });

          return (
            <div className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center gap-2">
                <Select
                  aria-label="Filter by scene"
                  value={sceneId}
                  onChange={(event) => setSceneId(event.target.value)}
                  options={[
                    { label: "All scenes", value: "all" },
                    ...sceneIds.map((id) => ({ label: id, value: id })),
                  ]}
                  className="w-52"
                />
                <Input
                  icon="search"
                  aria-label="Search panels"
                  placeholder="Search caption, camera, notes…"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  className="w-72"
                />
                <span className="font-mono text-[10px] text-subtle">
                  {filtered.length}/{panels.length} panels
                </span>
              </div>

              {filtered.length === 0 ? (
                <EmptyState icon="search" title="No panels match" description="Adjust the scene filter or search text." />
              ) : (
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
                  {filtered.map((panel) => (
                    <button
                      key={panel.id}
                      type="button"
                      onClick={() => setSelected(panel)}
                      className="flex flex-col gap-2 rounded-lg border border-line bg-surface-1 p-3 text-left transition-colors hover:border-line-strong hover:bg-surface-2"
                    >
                      <div className="flex items-center gap-2">
                        <span className="font-mono text-[10px] text-subtle">
                          PANEL {String(panel.index).padStart(2, "0")}
                        </span>
                        <span className="min-w-0 flex-1" />
                        <DocStateBadge state={panel.state} />
                      </div>
                      <div className="flex justify-center">
                        <AssetThumbnail type="image" src={panel.imageUrl} name={panel.caption} size={160} />
                      </div>
                      <div className="min-w-0">
                        <div className="truncate text-[12.5px] font-medium text-heading">{panel.caption}</div>
                        <div className="mt-0.5 flex items-center gap-1 text-[11px] text-muted">
                          <Icon name="camera" size={11} />
                          <span className="truncate">{panel.camera}</span>
                        </div>
                        {panel.notes ? (
                          <div className="mt-0.5 truncate text-[11px] italic text-subtle">{panel.notes}</div>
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
        title={selected ? `Panel ${String(selected.index).padStart(2, "0")} — ${selected.caption}` : "Panel"}
      >
        {selected ? (
          <div className="flex flex-col gap-4">
            <div className="flex justify-center">
              <AssetThumbnail type="image" src={selected.imageUrl} name={selected.caption} size={360} />
            </div>
            <KV
              rows={[
                { label: "Scene", value: selected.sceneId, mono: true },
                { label: "Shot", value: selected.shotId ?? "unlinked", mono: true },
                { label: "Camera", value: selected.camera },
                { label: "State", value: <DocStateBadge state={selected.state} /> },
                { label: "Notes", value: selected.notes || "—" },
              ]}
            />
          </div>
        ) : null}
      </Drawer>
    </PageContainer>
  );
}
