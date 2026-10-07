import { useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { useState } from "react";
import type { AssetDetail, AssetUsage, AssetVersion } from "../../../shared/types/assets";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { pushToast } from "../../../shared/state/uiStore";
import {
  AssetThumbnail,
  AsyncBoundary,
  Badge,
  Button,
  DataTable,
  Drawer,
  Input,
  KV,
  Modal,
  ReadingValue,
  Section,
  Skeleton,
  type Column,
} from "../../../shared/ui";
import {
  assetTypeLabel,
  dimensionReading,
  durationReading,
  formatBytes,
  formatDurationSec,
  relativeAgeMs,
  sizeReading,
} from "../format";

interface InspectorProps {
  assetId: string;
  onClose: () => void;
}

/**
 * Read-only overview plus the two edit affordances the library allows: rename
 * and tag. Versions and usage come from their own commands, each behind an
 * `AsyncBoundary` so a usage failure cannot hide the detail.
 */
export function AssetInspectorDrawer({ assetId, onClose }: InspectorProps) {
  const detailQuery = useDesktopQuery("assets_get", { query: { assetId } });
  const usageQuery = useDesktopQuery("assets_usage_get", { query: { assetId } });
  const versionsQuery = useDesktopQuery("assets_versions_list", { query: { assetId } });

  return (
    <Drawer open onClose={onClose} title="Asset inspector" size={560}>
      <AsyncBoundary query={detailQuery} errorTitle="Asset not found" skeleton={<Skeleton count={6} />}>
        {(asset) => (
          <AssetInspectorBody asset={asset} usage={usageQuery} versions={versionsQuery} onClose={onClose} />
        )}
      </AsyncBoundary>
    </Drawer>
  );
}

interface BodyProps {
  asset: AssetDetail;
  usage: UseQueryResult<AssetUsage[], Error>;
  versions: UseQueryResult<AssetVersion[], Error>;
  onClose: () => void;
}

function AssetInspectorBody({ asset, usage, versions, onClose }: BodyProps) {
  const client = useQueryClient();
  const update = useDesktopCommand("assets_update");
  const remove = useDesktopCommand("assets_delete");
  const [draft, setDraft] = useState<{ name: string; tags: string } | null>(null);
  const [confirming, setConfirming] = useState(false);

  const name = draft?.name ?? asset.name;
  const tagsText = draft?.tags ?? asset.tags.join(", ");
  const dirty = name.trim() !== asset.name || tagsText.trim() !== asset.tags.join(", ");

  const save = async () => {
    const tags = tagsText
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean);
    update.mutate(
      { query: { assetId: asset.id, name: name.trim(), tags } },
      {
        onSuccess: async () => {
          setDraft(null);
          await Promise.all([
            client.invalidateQueries({ queryKey: ["assets_get"] }),
            client.invalidateQueries({ queryKey: ["assets_list"] }),
          ]);
          pushToast("Asset updated", "ok");
        },
        onError: (error) => pushToast(`Update failed — ${error.message}`, "bad"),
      },
    );
  };

  const confirmDelete = () => {
    remove.mutate(
      { query: { assetId: asset.id } },
      {
        onSuccess: (result) => {
          pushToast(
            result.deleted ? `Asset "${asset.name}" deleted` : "Asset was already removed",
            result.deleted ? "neutral" : "warn",
          );
          void client.invalidateQueries({ queryKey: ["assets_list"] });
          setConfirming(false);
          onClose();
        },
        onError: (error) => pushToast(`Delete failed — ${error.message}`, "bad"),
      },
    );
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex gap-3">
        <AssetThumbnail type={asset.type} src={asset.previewUrl} name={asset.name} size={104} />
        <div className="min-w-0 flex-1">
          {draft ? (
            <Input id="asset-name" label="Name" value={name} onChange={(event) => setDraft({ name: event.target.value, tags: tagsText })} />
          ) : (
            <div className="text-[15px] font-semibold leading-snug text-heading">{asset.name}</div>
          )}
          <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
            <Badge tone="neutral">{assetTypeLabel(asset.type)}</Badge>
            <Badge tone="accent">v{asset.version}</Badge>
            {draft ? (
              <Input
                id="asset-tags"
                label="Tags"
                hint="comma separated"
                value={tagsText}
                onChange={(event) => setDraft({ name, tags: event.target.value })}
              />
            ) : asset.tags.length ? (
              asset.tags.map((tag) => (
                <span key={tag} className="rounded-full border border-line bg-surface-2 px-1.5 py-0.5 font-mono text-[9.5px] text-muted">
                  {tag}
                </span>
              ))
            ) : (
              <span className="text-[11px] text-subtle">no tags</span>
            )}
          </div>
          <div className="mt-2 flex gap-1.5">
            {draft ? (
              <>
                <Button size="sm" variant="primary" loading={update.isPending} disabled={!dirty || !name.trim()} onClick={() => void save()}>
                  Save
                </Button>
                <Button size="sm" onClick={() => setDraft(null)}>
                  Cancel
                </Button>
              </>
            ) : (
              <Button size="sm" icon="edit" onClick={() => setDraft({ name: asset.name, tags: asset.tags.join(", ") })}>
                Edit
              </Button>
            )}
          </div>
        </div>
      </div>

      <Section title="Identity">
        <KV
          rows={[
            { label: "Asset ID", value: asset.id, mono: true },
            { label: "Type", value: assetTypeLabel(asset.type) },
            { label: "Version", value: `v${asset.version}` },
            { label: "File size", value: <ReadingValue value={sizeReading(asset.sizeBytes)} render={formatBytes} /> },
            { label: "Location", value: <span className="break-all">{asset.location}</span>, mono: true },
            { label: "SHA-256", value: <span className="break-all">{asset.hash}</span>, mono: true },
            { label: "Created", value: relativeAgeMs(asset.createdAt) },
            { label: "Updated", value: relativeAgeMs(asset.updatedAt) },
          ]}
        />
      </Section>

      <Section title="Format">
        <KV
          rows={[
            { label: "MIME type", value: asset.format.mimeType, mono: true },
            {
              label: "Dimensions",
              value: (
                <ReadingValue
                  value={dimensionReading(asset.format.dimensions)}
                  render={(dimensions) => `${dimensions.width} × ${dimensions.height}`}
                />
              ),
            },
            {
              label: "Duration",
              value: <ReadingValue value={durationReading(asset.format.durationSec)} render={formatDurationSec} />,
            },
          ]}
        />
      </Section>

      <Section title="Metadata">
        {Object.keys(asset.metadata).length === 0 ? (
          <div className="text-[11.5px] text-muted">No metadata reported for this asset.</div>
        ) : (
          <KV rows={Object.entries(asset.metadata).map(([label, value]) => ({ label, value, mono: true }))} />
        )}
      </Section>

      <Section title="Used by">
        <AsyncBoundary query={usage} skeleton={<Skeleton count={2} />} errorTitle="Usage unavailable">
          {(rows) =>
            rows.length === 0 ? (
              <div className="text-[11.5px] text-muted">Not used by any film or project yet.</div>
            ) : (
              <ul className="flex flex-col gap-1.5">
                {rows.map((row) => (
                  <li
                    key={`${row.kind}-${row.id}`}
                    className="flex items-center gap-2 rounded-md border border-line bg-surface-2 px-2.5 py-1.5"
                  >
                    <Badge tone={row.kind === "film" ? "accent" : "info"}>{row.kind}</Badge>
                    <span className="min-w-0 flex-1 truncate text-[12px] text-text">{row.name}</span>
                    <span className="font-mono text-[10.5px] text-muted">v{row.version}</span>
                    {row.pinned ? <Badge tone="info">pinned</Badge> : <span className="text-[10px] text-subtle">latest</span>}
                  </li>
                ))}
              </ul>
            )
          }
        </AsyncBoundary>
      </Section>

      <Section title="Version history">
        <AsyncBoundary query={versions} skeleton={<Skeleton variant="table" />} errorTitle="Version history unavailable">
          {(rows) => <DataTable columns={VERSION_COLUMNS} rows={rows} rowKey={(row) => String(row.version)} dense />}
        </AsyncBoundary>
      </Section>

      <Section title="Danger zone">
        <div className="flex items-center gap-3">
          <Button variant="danger" icon="trash" onClick={() => setConfirming(true)}>
            Delete asset
          </Button>
          <span className="text-[11px] leading-snug text-muted">
            Consumers pinned to a version keep their copy; the library entry and history are removed.
          </span>
        </div>
      </Section>

      <Modal
        open={confirming}
        onClose={() => setConfirming(false)}
        title="Delete asset"
        footer={
          <>
            <Button onClick={() => setConfirming(false)}>Cancel</Button>
            <Button variant="danger" loading={remove.isPending} onClick={confirmDelete}>
              Delete
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-2 text-[12.5px] leading-relaxed text-text">
          <p>
            Delete <span className="font-semibold text-heading">{asset.name}</span> from the global asset library?
          </p>
          <p className="text-muted">
            Pinned film and project references point at immutable versions, so existing renders keep their file.
          </p>
        </div>
      </Modal>
    </div>
  );
}

const VERSION_COLUMNS: Column<AssetVersion>[] = [
  { key: "version", header: "Version", width: "78px", mono: true, render: (row) => `v${row.version}` },
  { key: "created", header: "Created", width: "96px", render: (row) => relativeAgeMs(row.createdAt) },
  {
    key: "size",
    header: "Size",
    width: "84px",
    align: "right",
    render: (row) => <ReadingValue value={sizeReading(row.sizeBytes)} render={formatBytes} />,
  },
  { key: "note", header: "Note", render: (row) => row.note ?? "—" },
];
