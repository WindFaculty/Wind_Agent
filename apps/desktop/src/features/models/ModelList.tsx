import { useState } from "react";
import type { Catalog } from "@/entities/catalog";
import { tokenCount, useUsage } from "@/entities/usage";
import { useClient, type Model, type ModelTier, type Provider } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatCount, formatDecimal } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { PageHead } from "@/shared/ui/Page";
import { Switch } from "@/shared/ui/Switch";
import css from "./ModelList.module.css";

const TIERS: Record<ModelTier, string> = { light: "Nhẹ", standard: "Tiêu chuẩn", strong: "Mạnh", voice: "Giọng nói" };

const abilities = (model: Model): string =>
  [
    ...(model.context_window === undefined ? [] : [`${formatCount(model.context_window)} token ngữ cảnh`]),
    ...(model.supports_tools ? ["dùng công cụ"] : []),
    ...(model.supports_reasoning ? ["suy luận"] : []),
    ...(model.local ? ["chạy trên máy"] : []),
  ].join(", ");

const price = ({ free, local, price: cost }: Model): string =>
  free || local ? "miễn phí" : cost ? `${formatDecimal(cost.input_usd_per_mtok)} / ${formatDecimal(cost.output_usd_per_mtok)} USD` : "chưa rõ giá";

function Group({ provider, models, used }: { provider: Provider; models: Model[]; used: ReadonlyMap<string, number> }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const { provider_id } = provider;
  const on = models.filter((model) => model.enabled).length;
  const set = (list: readonly Model[], enabled: boolean) =>
    void act(() =>
      client.model.enabled.set({ provider_id, models: list.map(({ model_id }) => ({ model_id, enabled })) }),
    );
  return (
    <section className={css.group}>
      <header>
        <h2>{provider.name}</h2>
        <span>
          {on} trên {models.length} model đang bật{!provider.enabled && ", provider đang tắt"}
        </span>
        <button type="button" data-link disabled={busy || on === models.length} onClick={() => set(models, true)}>
          Bật hết
        </button>
        <button type="button" data-link disabled={busy || on === 0} onClick={() => set(models, false)}>
          Tắt hết
        </button>
      </header>
      {problem && <p role="alert">{problem}</p>}
      <ul>
        {models.map((model) => (
          <li key={model.model_id} data-off={!model.enabled || undefined}>
            <b title={model.model_id}>{model.display_name}</b>
            <span>{model.tier && TIERS[model.tier]}</span>
            <span className={css.muted}>{abilities(model)}</span>
            <span className={css.muted}>{price(model)}</span>
            <span className={css.muted}>
              {used.has(model.model_id) ? formatCount(used.get(model.model_id) ?? 0) : "chưa dùng"}
            </span>
            <Switch
              label={`${model.enabled ? "Tắt" : "Bật"} ${model.display_name}`}
              on={model.enabled}
              disabled={busy}
              onChange={(enabled) => set([model], enabled)}
            />
          </li>
        ))}
      </ul>
    </section>
  );
}

export function ModelList({ catalog, words, onWords }: { catalog: Catalog; words: string; onWords(words: string): void }) {
  const client = useClient();
  const usage = useUsage(useNow(), 1);
  const { busy, problem, act } = useAction();
  const [asked, setAsked] = useState(false);
  const wanted = words.trim().toLocaleLowerCase("vi");
  const matches = (text: string) => text.toLocaleLowerCase("vi").includes(wanted);
  const groups = catalog.providers
    .map((provider) => ({
      provider,
      models: catalog.models.filter(
        (model) =>
          model.provider_id === provider.provider_id &&
          (matches(provider.name) || matches(model.display_name) || matches(model.model_id)),
      ),
    }))
    .filter(({ models }) => models.length > 0);
  const totals = usage.status === "ready" ? usage.data.models : [];

  return (
    <>
      <PageHead title="Model" lead="Chỉ model đang bật mới hiện khi chọn và mới được Auto model dùng. Giá tính cho một triệu token vào và ra, cột cuối là token dùng hôm nay.">
        <input
          type="search"
          className={css.search}
          aria-label="Tìm model"
          placeholder="Tìm model hoặc provider"
          value={words}
          onChange={(event) => onWords(event.target.value)}
        />
        <button
          type="button"
          data-link
          disabled={busy}
          onClick={() => void act(() => client.model.refresh({})).then(setAsked)}
        >
          {asked ? "Đang cập nhật danh sách" : "Cập nhật danh sách"}
        </button>
      </PageHead>
      {problem && <p role="alert">{problem}</p>}
      {groups.length === 0 && (
        <p className={css.muted}>{wanted ? `Không có model nào khớp với “${words.trim()}”.` : "Chưa có model nào."}</p>
      )}
      {groups.map(({ provider, models }) => (
        <Group
          key={provider.provider_id}
          provider={provider}
          models={models}
          used={
            new Map(
              totals
                .filter((entry) => entry.provider_id === provider.provider_id)
                .map((entry) => [entry.model_id, tokenCount(entry.totals.tokens)]),
            )
          }
        />
      ))}
    </>
  );
}
