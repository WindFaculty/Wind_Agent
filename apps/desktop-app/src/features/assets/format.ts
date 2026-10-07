/**
 * Asset-local presentation helpers. Feature-owned (no shared edits), so the
 * mapping from asset DTOs to labels/readings lives in exactly one place.
 */
import { relativeAge } from "../../lib/format";
import { ASSET_TYPES, type AssetType } from "../../shared/types/assets";
import { reading, unavailable, type Reading } from "../../shared/types/common";

export const ASSET_TYPE_LABELS: Record<AssetType, string> = {
  character: "Character",
  prop: "Prop",
  environment: "Environment",
  model3d: "3D Model",
  material: "Material",
  texture: "Texture",
  image: "Image",
  video: "Video",
  audio: "Audio",
};

export function assetTypeLabel(type: AssetType): string {
  return ASSET_TYPE_LABELS[type];
}

export const ASSET_TYPE_OPTIONS = [
  { label: "All types", value: "all" },
  ...ASSET_TYPES.map((type) => ({ label: ASSET_TYPE_LABELS[type], value: type })),
];

/** Asset timestamps are Unix milliseconds; `relativeAge` takes seconds. */
export function relativeAgeMs(ms: number | null, now: number = Date.now()): string {
  if (ms == null || !Number.isFinite(ms) || ms <= 0) return "unknown";
  return relativeAge(String(Math.floor(ms / 1000)), now);
}

export function formatBytes(bytes: number | null): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) return "unknown";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

export function formatDurationSec(seconds: number | null): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds <= 0) return "unknown";
  const total = Math.round(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = total % 60;
  if (hours > 0) return minutes ? `${hours}h ${minutes}m` : `${hours}h`;
  if (minutes > 0) return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
  return `${rest}s`;
}

/** Null means "the backend did not measure this", which renders as unknown. */
export function sizeReading(bytes: number | null): Reading<number> {
  return bytes != null && Number.isFinite(bytes)
    ? reading(bytes)
    : unavailable("the backend did not report a file size");
}

export function durationReading(seconds: number | null): Reading<number> {
  return seconds != null && Number.isFinite(seconds)
    ? reading(seconds)
    : unavailable("the format probe did not report a duration");
}

export function dimensionReading(
  dimensions: { width: number; height: number } | null,
): Reading<{ width: number; height: number }> {
  return dimensions
    ? reading(dimensions)
    : unavailable("the format probe did not report pixel dimensions");
}
