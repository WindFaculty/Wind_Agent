import { useCallback } from "react";
import { defineLive, updateLive, useLive, type AutoModel, type Client, type ModelRef, type Provider, type ProviderTestResult } from "@/shared/api";
import { modelKey, sameModel } from "@/shared/lib/model";
import { serial } from "@/shared/lib/serial";
import { applyCatalogEvent, providersInUse, type Catalog } from "./model";

export { chatModels, providersInUse, trouble, unusable, type Catalog } from "./model";
export { ProviderCondition } from "./ProviderCondition";
export { QuotaMeter } from "./QuotaMeter";

export const catalogLive = defineLive<null, Catalog, "model">({
  key: () => "",
  topic: () => "model",
  load: async (client) => {
    // The first watermark is the oldest, and applying an event twice changes nothing.
    const { items: providers, watermark } = await client.provider.list();
    const [{ items: models }, auto] = await Promise.all([client.model.list(), client.model.auto.get()]);
    return { data: { providers, models, auto }, watermark };
  },
  apply: applyCatalogEvent,
});

export const useCatalog = () => useLive(catalogLive, null);

const inOrder = serial();

/** Changes how `auto` chooses: shown at once, saved in the order the changes were made. */
export function changeAuto(client: Client, edit: (auto: AutoModel) => AutoModel): Promise<void> {
  return inOrder(async () => {
    const show = (auto: AutoModel) =>
      updateLive(client, catalogLive, null, (catalog) =>
        catalog.auto.revision > auto.revision ? catalog : { ...catalog, auto },
      );
    const seen: AutoModel[] = [];
    updateLive(client, catalogLive, null, (catalog) => {
      seen.push(catalog.auto);
      return catalog;
    });
    const [old] = seen;
    if (!old) return;
    const next = edit(old);
    show(next);
    const { revision: expected_revision, ...fields } = next;
    try {
      show(await client.model.auto.set({ ...fields, expected_revision }));
    } catch (error) {
      show(old);
      throw error;
    }
  });
}

/** Providers a test can say something about; without a key it only adds a failed call to the figures. */
export const testable = (catalog: Catalog): Provider[] => providersInUse(catalog).filter((provider) => provider.credential_saved);

/** Calls every provider that can answer once. Their condition and latency arrive with the catalogue. */
export async function testProviders(client: Client, catalog: Catalog): Promise<Map<string, ProviderTestResult>> {
  const results = await Promise.allSettled(
    testable(catalog).map(async ({ provider_id }) => [provider_id, await client.provider.test({ provider_id })] as const),
  );
  const refused = results.find((result) => result.status === "rejected");
  if (refused) throw refused.reason;
  return new Map(results.flatMap((result) => (result.status === "fulfilled" ? [result.value] : [])));
}

/** Names models the way their provider does; the id until the catalogue is known. */
export function useModelName(): (ref: ModelRef) => string {
  const state = useCatalog();
  const models = state.status === "ready" ? state.data.models : undefined;
  return useCallback(
    (ref) =>
      ref.provider_id === "auto"
        ? "Tự chọn"
        : (models?.find((model) => sameModel(model, ref))?.display_name ?? ref.model_id),
    [models],
  );
}

/** Options of a model list, keeping the current choice even when it is turned off. */
export function modelOptions(
  models: readonly ModelRef[],
  current: ModelRef | undefined,
  name: (ref: ModelRef) => string,
): (readonly [string, string])[] {
  const refs = [...new Map([...(current ? [current] : []), ...models].map((ref) => [modelKey(ref), ref])).entries()];
  const uses = new Map<string, number>();
  for (const [, ref] of refs) uses.set(name(ref), (uses.get(name(ref)) ?? 0) + 1);
  // Two providers may offer the same model.
  return refs.map(([key, ref]) => [key, (uses.get(name(ref)) ?? 0) > 1 ? `${name(ref)} (${ref.provider_id})` : name(ref)]);
}
