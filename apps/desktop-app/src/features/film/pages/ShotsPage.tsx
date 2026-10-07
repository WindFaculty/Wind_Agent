import { useState } from "react";
import type { Scene, ShootingView, Shot } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  Badge,
  DataTable,
  Drawer,
  EmptyState,
  Input,
  KV,
  PageHeader,
  Section,
  Select,
  VideoPlayer,
  type Column,
} from "../../../shared/ui";
import { ageFromMs, Chip } from "../components/core/bits";
import { ShotStatusBadge } from "../components/production/ProductionBits";
import { useFilmSelection } from "../state";

export function ShotsPage() {
  const filmId = useFilmSelection();
  const [sceneId, setSceneId] = useState("all");
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<Shot | null>(null);
  const scenesQuery = useDesktopQuery("film_scenes_list", { query: { filmId } });
  const query = useDesktopQuery("film_shots_list", {
    query: sceneId === "all" ? { filmId } : { filmId, sceneId },
  });
  const shootingQuery = useDesktopQuery("film_shooting_get", { query: { filmId } });

  const sceneTitle = (id: string) =>
    scenesQuery.data?.find((scene) => scene.id === id)?.title ?? id;

  const columns: Column<Shot>[] = [
    {
      key: "index",
      header: "#",
      width: "52px",
      mono: true,
      sortable: true,
      sortValue: (shot) => shot.index,
      render: (shot) => (
        <span className="font-mono text-[10px] text-subtle">{String(shot.index).padStart(2, "0")}</span>
      ),
    },
    {
      key: "shot",
      header: "Shot",
      sortable: true,
      sortValue: (shot) => shot.label,
      render: (shot) => (
        <div className="min-w-0 max-w-72">
          <div className="truncate text-[12px] font-medium text-heading">{shot.label}</div>
          <div className="truncate text-[11px] text-muted">{shot.description}</div>
        </div>
      ),
    },
    {
      key: "camera",
      header: "Camera",
      render: (shot) => (
        <div className="flex flex-wrap gap-1">
          <Chip>{shot.camera.move}</Chip>
          <Chip>{`${shot.camera.lensMm}mm`}</Chip>
          <Chip>{`${shot.camera.frameRate}fps`}</Chip>
          <Chip>{shot.camera.resolution}</Chip>
        </div>
      ),
    },
    {
      key: "duration",
      header: "Dur",
      width: "64px",
      mono: true,
      sortable: true,
      sortValue: (shot) => shot.durationSec,
      render: (shot) => `${shot.durationSec.toFixed(1)}s`,
    },
    {
      key: "takes",
      header: "Takes",
      width: "76px",
      mono: true,
      render: (shot) =>
        shot.selectedTake != null ? `${shot.takeCount} · t${shot.selectedTake}` : String(shot.takeCount),
    },
    {
      key: "status",
      header: "Status",
      width: "96px",
      render: (shot) => <ShotStatusBadge status={shot.status} />,
    },
    {
      key: "characters",
      header: "Cast",
      render: (shot) =>
        shot.characterIds.length > 0 ? (
          <div className="flex flex-wrap gap-1">
            {shot.characterIds.map((characterId) => (
              <Chip key={characterId}>{characterId}</Chip>
            ))}
          </div>
        ) : (
          <span className="text-subtle">—</span>
        ),
    },
    {
      key: "environment",
      header: "Environment",
      render: (shot) =>
        shot.environmentAssetId ? (
          <span className="font-mono text-[10.5px] text-muted">{shot.environmentAssetId}</span>
        ) : (
          <span className="text-subtle">—</span>
        ),
    },
    {
      key: "lighting",
      header: "Lighting",
      render: (shot) => <span className="text-[11px] text-muted">{shot.lightingPreset ?? "—"}</span>,
    },
    {
      key: "scene",
      header: "Scene",
      render: (shot) => <span className="text-[11px] text-muted">{sceneTitle(shot.sceneId)}</span>,
    },
  ];

  return (
    <PageContainer wide>
      <PageHeader
        title="Shots"
        description="Shot list with camera specs; click a row for the full specification and take history."
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(shots: Shot[]) => shots.length === 0}
        empty={
          <EmptyState
            icon="camera"
            title="No shots"
            description="No shots are planned for this film yet."
          />
        }
      >
        {(shots: Shot[]) => {
          const needle = search.trim().toLowerCase();
          const filtered = shots.filter((shot) => {
            if (!needle) return true;
            return [shot.label, shot.description, shot.id]
              .join(" ")
              .toLowerCase()
              .includes(needle);
          });

          return (
            <div className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center gap-2">
                <AsyncBoundary
                  query={scenesQuery}
                  skeleton={<div className="h-8 w-64 animate-pulse rounded-md bg-surface-3" />}
                >
                  {(scenes: Scene[]) => (
                    <Select
                      aria-label="Filter by scene"
                      value={sceneId}
                      onChange={(event) => setSceneId(event.target.value)}
                      options={[
                        { label: "All scenes", value: "all" },
                        ...scenes.map((scene) => ({
                          label: `Scene ${String(scene.index).padStart(2, "0")} — ${scene.title}`,
                          value: scene.id,
                        })),
                      ]}
                      className="w-64"
                    />
                  )}
                </AsyncBoundary>
                <Input
                  icon="search"
                  aria-label="Search shots"
                  placeholder="Search label, description, id…"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  className="w-72"
                />
                <span className="font-mono text-[10px] text-subtle">
                  {filtered.length}/{shots.length} shots
                </span>
              </div>

              <DataTable
                columns={columns}
                rows={filtered}
                rowKey={(shot) => shot.id}
                onRowClick={(shot) => setSelected(shot)}
                empty={<EmptyState icon="search" title="No shots match" description="Adjust the scene filter or search text." />}
              />
            </div>
          );
        }}
      </AsyncBoundary>

      <Drawer
        open={selected !== null}
        onClose={() => setSelected(null)}
        title={selected ? `Shot ${String(selected.index).padStart(2, "0")} — ${selected.label}` : "Shot"}
        size={520}
      >
        {selected ? (
          <div className="flex flex-col gap-4">
            <VideoPlayer
              src={selected.previewUrl ?? selected.renderUrl}
              label={`Shot ${selected.index} preview`}
            />
            <KV
              rows={[
                { label: "Id", value: selected.id, mono: true },
                { label: "Scene", value: sceneTitle(selected.sceneId) },
                { label: "Move", value: selected.camera.move, mono: true },
                { label: "Lens", value: `${selected.camera.lensMm} mm`, mono: true },
                { label: "Frame rate", value: `${selected.camera.frameRate} fps`, mono: true },
                { label: "Resolution", value: selected.camera.resolution, mono: true },
                { label: "Angle", value: selected.camera.angle },
                { label: "Duration", value: `${selected.durationSec.toFixed(1)}s`, mono: true },
                { label: "Status", value: <ShotStatusBadge status={selected.status} /> },
                {
                  label: "Selected take",
                  value: selected.selectedTake != null ? `take ${selected.selectedTake}` : "none",
                  mono: true,
                },
                { label: "Environment", value: selected.environmentAssetId ?? "—", mono: true },
                { label: "Lighting", value: selected.lightingPreset ?? "—" },
                {
                  label: "Characters",
                  value: selected.characterIds.length > 0 ? selected.characterIds.join(", ") : "—",
                  mono: true,
                },
              ]}
            />
            <Section title="Take history">
              <AsyncBoundary
                query={shootingQuery}
                skeleton={<div className="text-[11px] text-muted">loading takes…</div>}
                isEmpty={(view: ShootingView) =>
                  view.takes.filter((take) => take.shotId === selected.id).length === 0
                }
                empty={
                  <EmptyState
                    icon="clapper"
                    title="No takes"
                    description="takes arrive with desktop/10-film-recording"
                  />
                }
              >
                {(view: ShootingView) => (
                  <ul className="flex flex-col">
                    {view.takes
                      .filter((take) => take.shotId === selected.id)
                      .map((take) => (
                        <li
                          key={`${take.shotId}-${take.take}`}
                          className="flex items-center gap-2 border-b border-line/60 py-1.5 last:border-b-0"
                        >
                          <span className="w-8 shrink-0 font-mono text-[10.5px] text-subtle">t{take.take}</span>
                          <Badge tone={take.ok ? "ok" : "bad"}>{take.ok ? "ok" : "failed"}</Badge>
                          <span className="min-w-0 flex-1 truncate text-[11.5px] text-muted">
                            {take.note ?? "—"}
                          </span>
                          <span className="shrink-0 text-[10.5px] text-subtle">{ageFromMs(take.at)}</span>
                        </li>
                      ))}
                  </ul>
                )}
              </AsyncBoundary>
            </Section>
          </div>
        ) : null}
      </Drawer>
    </PageContainer>
  );
}
