/**
 * Scene/shot usage for the film assets tab.
 *
 * Foundation has no asset-registry usage map yet (`docs/desktop/BASELINE.md`
 * section 6: the global asset registry does not exist), so usage is derived
 * from the scene fixtures (`Scene.assetIds`) and the shot fixtures
 * (`Shot.environmentAssetId`). `derived` is false until both queries succeed so
 * the page can say "usage map arrives with desktop/02-assets" instead of
 * implying an empty usage map is a real measurement.
 */
import { useMemo } from "react";
import { useDesktopQuery } from "../../../shared/ipc/client";

export interface ProductionAssetUsage {
  scenes: string[];
  shots: string[];
}

export function useProductionAssetUsage(filmId: string) {
  const scenesQuery = useDesktopQuery("film_scenes_list", { query: { filmId } });
  const shotsQuery = useDesktopQuery("film_shots_list", { query: { filmId } });

  const usage = useMemo(() => {
    const map = new Map<string, ProductionAssetUsage>();
    const entry = (assetId: string): ProductionAssetUsage => {
      let found = map.get(assetId);
      if (!found) {
        found = { scenes: [], shots: [] };
        map.set(assetId, found);
      }
      return found;
    };

    for (const scene of scenesQuery.data ?? []) {
      for (const assetId of scene.assetIds) entry(assetId).scenes.push(scene.id);
    }
    for (const shot of shotsQuery.data ?? []) {
      if (shot.environmentAssetId) entry(shot.environmentAssetId).shots.push(shot.id);
    }
    return map;
  }, [scenesQuery.data, shotsQuery.data]);

  return { usage, derived: scenesQuery.isSuccess && shotsQuery.isSuccess };
}
