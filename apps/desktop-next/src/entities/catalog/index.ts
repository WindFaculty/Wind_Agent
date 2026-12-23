import { useCallback } from "react";
import { defineLive, updateLive, useLive, type AutoModel, type Client, type ModelRef } from "@/shared/api";
import { modelKey, sameModel } from "@/shared/lib/model";
import { applyCatalogEvent, type Catalog } from "./model";

export { chatModels, trouble, unusable, type Catalog } from "./model";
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

const saving = new WeakMap<Client, Promise<unknown>>();

/** Changes how `auto` chooses: shown at once, saved in the order the changes were made. */
export function changeAuto(client: Client, edit: (auto: AutoModel) => AutoModel): Promise<void> {
  const save = async () => {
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
  };
  const done = (saving.get(client) ?? Promise.resolve()).then(save);
  saving.set(client, done.catch(() => undefined));
  return done;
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
export const modelOptions = (models: readonly ModelRef[], current: ModelRef | undefined, name: (ref: ModelRef) => string) =>
  [...new Map([...(current ? [current] : []), ...models].map((ref) => [modelKey(ref), name(ref)] as const))];
