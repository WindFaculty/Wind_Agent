/**
 * Test-only mock handlers for the Asset Library. Owner: desktop/02-assets.
 *
 * Production no longer installs these: the seven `assets_*` commands are real
 * Rust commands, so `call()` falls through to Tauri IPC. This module exists so
 * `src/test/mocks.ts` keeps fixture-backed UI tests deterministic; it must
 * never be imported by production code (`app/bootstrap/mocks.ts` does not).
 *
 * Registering resets the fixture store, so tests start from canon every time.
 * List endpoints pass through `scenarioList` so the topbar scenario switch
 * exercises EMPTY and PARTIAL states.
 */
import { registerMockHandler, scenarioList } from "../../../shared/ipc/mock";
import type {
  AssetByIdQuery,
  AssetDetail,
  AssetImportRequest,
  AssetsQuery,
  AssetType,
  AssetUpdateRequest,
} from "../../../shared/types/assets";
import { AppError } from "../../../shared/types/common";
import {
  assetFixtures,
  decorateAsset,
  hash64,
  nextAssetSequence,
  resetAssetFixtures,
  toAssetSummary,
} from "./fixtures";

const EXTENSION_TYPES: Record<string, AssetType> = {
  fbx: "model3d",
  obj: "model3d",
  glb: "model3d",
  usd: "model3d",
  usda: "model3d",
  umap: "environment",
  uasset: "material",
  exr: "texture",
  tga: "texture",
  hdr: "texture",
  png: "image",
  jpg: "image",
  jpeg: "image",
  tif: "image",
  mp4: "video",
  mov: "video",
  mkv: "video",
  wav: "audio",
  mp3: "audio",
  flac: "audio",
};

const EXTENSION_MIME: Record<string, string> = {
  fbx: "model/fbx",
  obj: "model/obj",
  glb: "model/gltf-binary",
  umap: "application/octet-stream",
  uasset: "application/octet-stream",
  exr: "image/x-exr",
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  mp4: "video/mp4",
  mov: "video/quicktime",
  mkv: "video/x-matroska",
  wav: "audio/wav",
  mp3: "audio/mpeg",
  flac: "audio/flac",
};

function unwrap<T>(raw: unknown): T {
  return (raw as { query: T }).query;
}

function extensionOf(path: string): string {
  const file = path.split(/[\\/]/).pop() ?? path;
  const dot = file.lastIndexOf(".");
  return dot > 0 ? file.slice(dot + 1).toLowerCase() : "";
}

function fileStem(path: string): string {
  const file = path.split(/[\\/]/).pop() ?? path;
  const dot = file.lastIndexOf(".");
  const stem = dot > 0 ? file.slice(0, dot) : file;
  return stem || "imported-asset";
}

function requireAsset(assetId: string): AssetDetail {
  const asset = assetFixtures().assets.find((item) => item.id === assetId);
  if (!asset) {
    throw new AppError({ code: "NOT_FOUND", message: `asset ${assetId} not found`, retryable: false });
  }
  return asset;
}

export function registerAssetsTestMocks(): void {
  resetAssetFixtures();

  registerMockHandler("assets_list", async (raw) => {
    const query = (raw as { query?: AssetsQuery } | undefined)?.query ?? {};
    const store = assetFixtures();
    let items = store.assets.map((asset) => toAssetSummary(asset, store.usage[asset.id] ?? []));

    const search = query.search?.trim().toLowerCase();
    if (search) {
      items = items.filter(
        (asset) =>
          asset.name.toLowerCase().includes(search) ||
          asset.id.toLowerCase().includes(search) ||
          asset.tags.some((tag) => tag.toLowerCase().includes(search)),
      );
    }
    if (query.type) {
      items = items.filter((asset) => asset.type === query.type);
    }
    if (query.tags?.length) {
      const wanted = query.tags.map((tag) => tag.toLowerCase());
      items = items.filter((asset) => {
        const owned = asset.tags.map((tag) => tag.toLowerCase());
        return wanted.every((tag) => owned.includes(tag));
      });
    }

    switch (query.sort ?? "updated") {
      case "name":
        items.sort((a, b) => a.name.localeCompare(b.name));
        break;
      case "size":
        items.sort((a, b) => (b.sizeBytes ?? -1) - (a.sizeBytes ?? -1));
        break;
      default:
        items.sort((a, b) => b.updatedAt - a.updatedAt);
    }
    return scenarioList(items);
  });

  registerMockHandler("assets_get", async (raw) => {
    const { assetId } = unwrap<AssetByIdQuery>(raw);
    const store = assetFixtures();
    return decorateAsset(requireAsset(assetId), store.usage[assetId] ?? []);
  });

  registerMockHandler("assets_usage_get", async (raw) => {
    const { assetId } = unwrap<AssetByIdQuery>(raw);
    requireAsset(assetId);
    return scenarioList(assetFixtures().usage[assetId] ?? []);
  });

  registerMockHandler("assets_versions_list", async (raw) => {
    const { assetId } = unwrap<AssetByIdQuery>(raw);
    requireAsset(assetId);
    return scenarioList(assetFixtures().versions[assetId] ?? []);
  });

  registerMockHandler("assets_update", async (raw) => {
    const request = unwrap<AssetUpdateRequest>(raw);
    const store = assetFixtures();
    const asset = requireAsset(request.assetId);
    if (request.name != null) {
      const name = request.name.trim();
      if (!name) {
        throw new AppError({ code: "INVALID", message: "asset name cannot be empty", retryable: false });
      }
      asset.name = name;
    }
    if (request.tags != null) asset.tags = [...request.tags];
    asset.updatedAt = Date.now();
    return decorateAsset(asset, store.usage[asset.id] ?? []);
  });

  registerMockHandler("assets_delete", async (raw) => {
    const { assetId } = unwrap<AssetByIdQuery>(raw);
    const store = assetFixtures();
    const before = store.assets.length;
    store.assets = store.assets.filter((asset) => asset.id !== assetId);
    delete store.usage[assetId];
    delete store.versions[assetId];
    return { deleted: store.assets.length < before };
  });

  registerMockHandler("assets_import", async (raw) => {
    const request = unwrap<AssetImportRequest>(raw);
    const sourcePath = request.sourcePath?.trim();
    if (!sourcePath) {
      throw new AppError({ code: "INVALID", message: "a source path is required", retryable: false });
    }
    const extension = extensionOf(sourcePath);
    const type = request.type ?? EXTENSION_TYPES[extension] ?? "image";
    const now = Date.now();
    const id = `asset-import-${nextAssetSequence()}`;
    const detail: AssetDetail = {
      id,
      name: fileStem(sourcePath),
      type,
      tags: request.tags ?? [],
      version: 1,
      previewUrl: null,
      sizeBytes: null,
      updatedAt: now,
      usedByCount: 0,
      location: sourcePath,
      hash: hash64(sourcePath),
      createdAt: now,
      format: { mimeType: EXTENSION_MIME[extension] ?? "application/octet-stream", dimensions: null, durationSec: null },
      metadata: { imported: new Date(now).toISOString(), source: sourcePath },
      pins: [],
    };
    const store = assetFixtures();
    store.assets.push(detail);
    store.usage[id] = [];
    store.versions[id] = [{ version: 1, createdAt: now, hash: detail.hash, sizeBytes: null, note: "initial import" }];
    return detail;
  });
}
