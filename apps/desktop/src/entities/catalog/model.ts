import type { AutoModel, Model, ModelEvent, ModelRef, Provider } from "@/shared/api";
import { modelKey, sameModel } from "@/shared/lib/model";

export interface Catalog {
  providers: Provider[];
  models: Model[];
  auto: AutoModel;
}

function upsert<T>(list: T[], entry: T, key: (entry: T) => string): T[] {
  const at = list.findIndex((other) => key(other) === key(entry));
  return at < 0 ? [...list, entry] : list.with(at, entry);
}

export function applyCatalogEvent(catalog: Catalog, event: ModelEvent): Catalog {
  const { providers, models } = catalog;
  switch (event.type) {
    case "model.updated":
      return { ...catalog, models: upsert(models, event.data, modelKey) };
    case "model.removed":
      return { ...catalog, models: models.filter((model) => !sameModel(model, event.data)) };
    case "provider.updated":
      return { ...catalog, providers: upsert(providers, event.data, (provider) => provider.provider_id) };
    case "provider.removed": {
      const { provider_id } = event.data;
      const others = <T extends { provider_id: string }>(list: T[]) => list.filter((entry) => entry.provider_id !== provider_id);
      return { ...catalog, providers: others(providers), models: others(models) };
    }
    case "credential.changed":
      return {
        ...catalog,
        providers: providers.map((provider) =>
          provider.provider_id === event.data.provider_id
            ? { ...provider, credential_saved: event.data.has_key }
            : provider,
        ),
      };
    case "auto_model.updated":
      return event.data.revision < catalog.auto.revision ? catalog : { ...catalog, auto: event.data };
    default:
      return catalog;
  }
}

/** Why a model would be passed over now; undefined when it can be used. */
export function unusable({ providers, models }: Catalog, ref: ModelRef): string | undefined {
  const provider = providers.find((entry) => entry.provider_id === ref.provider_id);
  const model = models.find((entry) => sameModel(entry, ref));
  if (!provider || !model) return "không còn trong danh sách";
  if (!provider.enabled) return `${provider.name} đang tắt`;
  if (!model.enabled) return "đang tắt";
  if (!provider.credential_saved) return `${provider.name} ${provider.auth === "account" ? "chưa đăng nhập" : "chưa có khóa"}`;
  if (provider.health.state === "open") return `${provider.name} đang nghỉ vì lỗi`;
  if (model.health?.state === "open") return "đang nghỉ vì lỗi";
  if (model.rate_limit?.daily_exhausted) return "đã hết hạn mức ngày";
  return undefined;
}

/** Models that text work can be given to. */
export const chatModels = ({ providers, models }: Catalog): Model[] => {
  const on = new Set(providers.filter((provider) => provider.enabled).map((provider) => provider.provider_id));
  return models.filter((model) => model.enabled && model.tier !== "voice" && on.has(model.provider_id));
};

/** What stands in the way of using a provider; undefined when nothing does. */
export function trouble({ health, credential_saved, auth }: Provider): string | undefined {
  if (!credential_saved) return auth === "account" ? "Chưa đăng nhập" : "Chưa có khóa API";
  if (health.state === "healthy" || health.state === "unknown") return undefined;
  return health.reason ?? (health.state === "open" ? "Đang tạm nghỉ vì lỗi" : "Hoạt động không ổn định");
}

/** Providers that are on and set up. The host knows many more, without a key or a model in use. */
export function providersInUse({ providers, models }: Catalog): Provider[] {
  const called = new Set(models.filter((model) => model.enabled).map((model) => model.provider_id));
  return providers.filter(
    ({ enabled, credential_saved, provider_id }) => enabled && (credential_saved || called.has(provider_id)),
  );
}
