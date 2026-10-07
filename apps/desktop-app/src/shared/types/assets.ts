/** `features/assets` domain contract. Backend branch: `desktop/02-assets`. */

export type AssetType =
  | "character"
  | "prop"
  | "environment"
  | "model3d"
  | "material"
  | "texture"
  | "image"
  | "video"
  | "audio";

export const ASSET_TYPES: readonly AssetType[] = [
  "character",
  "prop",
  "environment",
  "model3d",
  "material",
  "texture",
  "image",
  "video",
  "audio",
];

export interface AssetSummary {
  id: string;
  name: string;
  type: AssetType;
  tags: string[];
  version: number;
  previewUrl: string | null;
  sizeBytes: number | null;
  updatedAt: number;
  usedByCount: number;
}

export interface AssetFormat {
  mimeType: string;
  dimensions: { width: number; height: number } | null;
  durationSec: number | null;
}

export interface AssetDetail extends AssetSummary {
  location: string;
  hash: string;
  createdAt: number;
  format: AssetFormat;
  metadata: Record<string, string>;
  /** Version pins per consumer, so an asset update cannot break an old film. */
  pins: { consumer: string; version: number }[];
}

export interface AssetVersion {
  version: number;
  createdAt: number;
  hash: string;
  sizeBytes: number | null;
  note: string | null;
}

export interface AssetUsage {
  kind: "film" | "project";
  id: string;
  name: string;
  version: number;
  pinned: boolean;
}

export interface AssetsQuery {
  search?: string;
  type?: AssetType;
  tags?: string[];
  sort?: "name" | "updated" | "size";
}

export interface AssetUpdateRequest {
  assetId: string;
  name?: string;
  tags?: string[];
}

export interface AssetImportRequest {
  sourcePath: string;
  type?: AssetType;
  tags?: string[];
}

export interface AssetByIdQuery {
  assetId: string;
}
