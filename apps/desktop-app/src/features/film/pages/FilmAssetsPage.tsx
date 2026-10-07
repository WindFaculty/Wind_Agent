import type { StageArtifact } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import {
  AsyncBoundary,
  DataTable,
  EmptyState,
  PageHeader,
  type Column,
} from "../../../shared/ui";
import { ageFromMs, Chip } from "../components/core/bits";
import { AssetIdLink, formatBytes } from "../components/production/ProductionBits";
import { useProductionAssetUsage } from "../hooks/useProductionAssetUsage";
import { useFilmSelection } from "../state";

export function FilmAssetsPage() {
  const filmId = useFilmSelection();
  const query = useDesktopQuery("film_artifacts_list", { query: { filmId } });
  const { usage, derived } = useProductionAssetUsage(filmId);

  const columns: Column<StageArtifact>[] = [
    {
      key: "label",
      header: "Artifact",
      render: (artifact) => (
        <div className="min-w-0 max-w-80">
          <div className="truncate text-[12px] font-medium text-heading">{artifact.label}</div>
          <AssetIdLink assetId={artifact.id} />
        </div>
      ),
    },
    {
      key: "version",
      header: "Ver",
      width: "56px",
      mono: true,
      sortable: true,
      sortValue: (artifact) => artifact.version,
      render: (artifact) => `v${artifact.version}`,
    },
    {
      key: "created",
      header: "Created",
      width: "96px",
      sortable: true,
      sortValue: (artifact) => artifact.createdAt,
      render: (artifact) => <span className="text-[11px] text-muted">{ageFromMs(artifact.createdAt)}</span>,
    },
    {
      key: "size",
      header: "Size",
      width: "84px",
      mono: true,
      sortable: true,
      sortValue: (artifact) => artifact.sizeBytes ?? -1,
      render: (artifact) => formatBytes(artifact.sizeBytes),
    },
    {
      key: "location",
      header: "Location",
      render: (artifact) => (
        <span className="block max-w-72 truncate font-mono text-[10.5px] text-muted" title={artifact.location}>
          {artifact.location}
        </span>
      ),
    },
    {
      key: "usage",
      header: "Used by scene/shot",
      render: (artifact) => {
        if (!derived) return <span className="text-subtle">—</span>;
        const entry = usage.get(artifact.id);
        if (!entry || (entry.scenes.length === 0 && entry.shots.length === 0)) {
          return <span className="text-subtle">no scene/shot usage</span>;
        }
        return (
          <div className="flex flex-wrap gap-1">
            {[...entry.scenes, ...entry.shots].map((id) => (
              <Chip key={id}>{id}</Chip>
            ))}
          </div>
        );
      },
    },
  ];

  return (
    <PageContainer wide>
      <PageHeader
        title="Assets"
        description="Asset references pinned by this film, with the scenes and shots that use them."
      />

      <AsyncBoundary
        query={query}
        skeleton={<div className="h-72 animate-pulse rounded-lg bg-surface-3" />}
        isEmpty={(artifacts: StageArtifact[]) => artifacts.filter((a) => a.kind === "asset").length === 0}
        empty={
          <EmptyState
            icon="assets"
            title="No asset references"
            description="This film pins no assets yet."
          />
        }
      >
        {(artifacts: StageArtifact[]) => {
          const assets = artifacts.filter((artifact) => artifact.kind === "asset");
          return (
            <div className="flex flex-col gap-3">
              <DataTable
                columns={columns}
                rows={assets}
                rowKey={(artifact) => artifact.id}
                empty={
                  <EmptyState
                    icon="assets"
                    title="No asset references"
                    description="This film pins no assets yet."
                  />
                }
              />
              {!derived ? (
                <div className="text-[11px] text-subtle">usage map arrives with desktop/02-assets</div>
              ) : null}
            </div>
          );
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}
