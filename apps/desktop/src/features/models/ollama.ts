import type {
  GpuInfo,
  ModelCatalogEntry,
  OllamaLoaded,
  SafeU64,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export type VramFit = "fits" | "tight" | "too_large" | "unknown";

export interface PullProgressState {
  model: string;
  completed: number;
  total: number;
  status: string;
}

export function pullPercent(progress: PullProgressState | undefined): number | null {
  if (!progress || progress.total <= 0) return null;
  const percent = Math.round((progress.completed / progress.total) * 100);
  return Math.min(100, Math.max(0, percent));
}

export function formatMib(mib: SafeU64 | undefined): string {
  if (mib === undefined) return vi.models.ollama.unknownVram;
  if (mib >= 1024) {
    return `${Math.round((mib / 1024) * 10) / 10} GB`;
  }
  return `${Math.round(mib)} MB`;
}

export function vramUsedPercent(gpu: GpuInfo | undefined): number | null {
  if (!gpu || gpu.vram_total_mib <= 0) return null;
  const percent = Math.round((gpu.vram_used_mib / gpu.vram_total_mib) * 100);
  return Math.min(100, Math.max(0, percent));
}

export function vramText(gpu: GpuInfo): string {
  return vi.models.ollama.vram(
    formatMib(gpu.vram_used_mib),
    formatMib(gpu.vram_total_mib),
  );
}

/** Compare one model's resident size with the GPU total and current headroom. */
export function vramFit(
  model: Pick<ModelCatalogEntry, "vram_mib">,
  gpu: GpuInfo | undefined,
): VramFit {
  if (model.vram_mib === undefined || !gpu || gpu.vram_total_mib <= 0) return "unknown";
  if (model.vram_mib > gpu.vram_total_mib) return "too_large";
  if (gpu.vram_used_mib + model.vram_mib > gpu.vram_total_mib) return "tight";
  return "fits";
}

const FIT_LABELS: Record<VramFit, string> = {
  fits: vi.models.ollama.fitFits,
  tight: vi.models.ollama.fitTight,
  too_large: vi.models.ollama.fitTooLarge,
  unknown: vi.models.ollama.fitUnknown,
};

export function vramFitLabel(fit: VramFit): string {
  return FIT_LABELS[fit];
}

export function expiresText(loaded: OllamaLoaded, now = Date.now()): string | null {
  if (loaded.until_ms === undefined) return null;
  const remaining = Number(loaded.until_ms) - now;
  if (remaining <= 0) return vi.models.ollama.expired;
  return vi.models.ollama.expiresIn(Math.ceil(remaining / 60_000));
}
