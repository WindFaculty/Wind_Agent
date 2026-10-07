import { useState } from "react";
import { useNavigate, useParams } from "react-router";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { useDesktopQuery } from "../../../shared/ipc/client";
import type { AssetSummary, AssetType, AssetsQuery } from "../../../shared/types/assets";
import {
  AsyncBoundary,
  AssetThumbnail,
  Badge,
  Button,
  EmptyState,
  Input,
  PageHeader,
  ReadingValue,
  Select,
  Skeleton,
} from "../../../shared/ui";
import { ImportAssetModal } from "../components/ImportAssetModal";
import { AssetInspectorDrawer } from "../components/AssetInspectorDrawer";
import { ASSET_TYPE_OPTIONS, assetTypeLabel, formatBytes, relativeAgeMs, sizeReading } from "../format";

type SortKey = NonNullable<AssetsQuery["sort"]>;

const SORT_OPTIONS = [
  { label: "Recently updated", value: "updated" },
  { label: "Name", value: "name" },
  { label: "Largest first", value: "size" },
];

/**
 * Global Asset Library (`wind_agent_v1.md` section 11). Assets are global; a
 * Film or Project holds a versioned reference, never a copy. The selected
 * asset is the `:assetId` route param, so the inspector is deep-linkable and
 * the grid stays cached behind it.
 */
export function AssetsPage() {
  const { assetId } = useParams();
  const navigate = useNavigate();
  const [search, setSearch] = useState("");
  const [type, setType] = useState<AssetType | "all">("all");
  const [tagsText, setTagsText] = useState("");
  const [sort, setSort] = useState<SortKey>("updated");
  const [importOpen, setImportOpen] = useState(false);

  const tags = tagsText
    .split(",")
    .map((tag) => tag.trim())
    .filter(Boolean);
  const args: AssetsQuery = {
    sort,
    ...(search.trim() ? { search: search.trim() } : {}),
    ...(type === "all" ? {} : { type }),
    ...(tags.length ? { tags } : {}),
  };
  const query = useDesktopQuery("assets_list", { query: args });
  const filtered = Boolean(search.trim() || type !== "all" || tags.length);

  const clearFilters = () => {
    setSearch("");
    setType("all");
    setTagsText("");
  };

  return (
    <PageContainer wide>
      <PageHeader
        title="Asset Library"
        description="Global characters, props, environments, models, materials, textures, images, video and audio."
        actions={
          <Button icon="upload" onClick={() => setImportOpen(true)}>
            Import
          </Button>
        }
      />

      <div className="flex flex-wrap items-end gap-2">
        <Input
          aria-label="Search assets"
          icon="search"
          placeholder="Search name, id or tag…"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
          className="w-64"
        />
        <Select
          aria-label="Filter by type"
          value={type}
          onChange={(event) => setType(event.target.value as AssetType | "all")}
          options={ASSET_TYPE_OPTIONS}
          className="w-40"
        />
        <Input
          aria-label="Filter by tags"
          icon="filter"
          placeholder="tags, comma separated"
          value={tagsText}
          onChange={(event) => setTagsText(event.target.value)}
          className="w-56"
        />
        <Select
          aria-label="Sort assets"
          value={sort}
          onChange={(event) => setSort(event.target.value as SortKey)}
          options={SORT_OPTIONS}
          className="w-44"
        />
        {filtered ? (
          <Button size="sm" variant="ghost" onClick={clearFilters}>
            Clear filters
          </Button>
        ) : null}
      </div>

      <AsyncBoundary
        query={query}
        isEmpty={(items) => items.length === 0}
        empty={
          <EmptyState
            icon="assets"
            title={filtered ? "No assets match these filters" : "No assets yet"}
            description={
              filtered
                ? "Widen the search, type or tag filter to see more of the library."
                : "Import a file to start the global asset library."
            }
            action={
              filtered ? (
                <Button size="sm" onClick={clearFilters}>
                  Clear filters
                </Button>
              ) : (
                <Button size="sm" icon="upload" onClick={() => setImportOpen(true)}>
                  Import an asset
                </Button>
              )
            }
          />
        }
        skeleton={<Skeleton variant="card" count={3} />}
      >
        {(items) => (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3" data-testid="asset-grid">
            {items.map((asset) => (
              <AssetCard key={asset.id} asset={asset} onOpen={() => navigate(`/assets/${asset.id}`)} />
            ))}
          </div>
        )}
      </AsyncBoundary>

      <ImportAssetModal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        onImported={(detail) => navigate(`/assets/${detail.id}`)}
      />
      {assetId ? <AssetInspectorDrawer assetId={assetId} onClose={() => navigate("/assets")} /> : null}
    </PageContainer>
  );
}

function AssetCard({ asset, onOpen }: { asset: AssetSummary; onOpen: () => void }) {
  return (
    <button
      type="button"
      data-testid="asset-card"
      onClick={onOpen}
      className="flex flex-col gap-2.5 rounded-lg border border-line bg-surface-1 p-3 text-left transition-colors hover:border-line-strong hover:bg-surface-2"
    >
      <div className="flex min-w-0 gap-3">
        <AssetThumbnail type={asset.type} src={asset.previewUrl} name={asset.name} />
        <div className="min-w-0 flex-1">
          <div className="truncate text-[13px] font-medium text-heading">{asset.name}</div>
          <div className="mt-1 flex flex-wrap items-center gap-1.5">
            <Badge tone="neutral">{assetTypeLabel(asset.type)}</Badge>
            <span className="font-mono text-[10px] text-subtle">v{asset.version}</span>
          </div>
          {asset.tags.length ? (
            <div className="mt-1.5 flex flex-wrap gap-1">
              {asset.tags.map((tag) => (
                <span key={tag} className="rounded-full border border-line bg-surface-2 px-1.5 py-0.5 font-mono text-[9.5px] text-muted">
                  {tag}
                </span>
              ))}
            </div>
          ) : null}
        </div>
      </div>
      <div className="flex items-center justify-between gap-2 border-t border-line pt-2 text-[10.5px] text-subtle">
        <span>{asset.usedByCount > 0 ? `used by ${asset.usedByCount}` : "unused"}</span>
        <span className="flex items-center gap-2">
          <ReadingValue value={sizeReading(asset.sizeBytes)} render={formatBytes} />
          <span>{relativeAgeMs(asset.updatedAt)}</span>
        </span>
      </div>
    </button>
  );
}
