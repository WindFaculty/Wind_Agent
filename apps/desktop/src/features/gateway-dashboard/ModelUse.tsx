import { useState } from "react";
import { useModelName, type Catalog } from "@/entities/catalog";
import { tokenCount } from "@/entities/usage";
import type { UsageModelTotals } from "@/shared/api";
import { formatCount, formatPercent, formatUsd } from "@/shared/lib/format";
import { sameModel } from "@/shared/lib/model";
import { Meter } from "@/shared/ui/State";
import { Table } from "@/shared/ui/Table";
import css from "./Dashboard.module.css";
import { byTokens, ratio } from "./figures";

const FEW = 8;

export function ModelUse({ catalog, models, words }: { catalog: Catalog; models: UsageModelTotals[]; words: string }) {
  const nameOf = useModelName();
  const [all, setAll] = useState(false);
  const sorted = models.toSorted(byTokens);
  const total = sorted.reduce((sum, { totals }) => sum + tokenCount(totals.tokens), 0);
  const cost = (entry: UsageModelTotals): string => {
    if (Number(entry.totals.cost_usd) > 0) return formatUsd(entry.totals.cost_usd);
    const model = catalog.models.find((known) => sameModel(known, entry));
    return model?.free || model?.local ? "Miễn phí" : model && !model.price ? "Chưa rõ giá" : formatUsd("0");
  };
  return (
    <section>
      <header className={css.title}>
        <h2>Theo model, {words}</h2>
        {sorted.length > FEW && (
          <button type="button" data-link aria-expanded={all} onClick={() => setAll(!all)}>
            {all ? "Thu gọn" : `Xem cả ${sorted.length} model`}
          </button>
        )}
      </header>
      {sorted.length === 0 ? (
        <p className={css.muted}>Chưa gọi model nào trong khoảng này.</p>
      ) : (
        <Table>
          <thead>
            <tr>
              <th>Model</th>
              <th>Provider</th>
              <th data-number>Yêu cầu</th>
              <th data-number>Có lỗi</th>
              <th data-number>Token vào</th>
              <th data-number>Token ra</th>
              <th data-number>Chi phí</th>
              <th>Phần token</th>
            </tr>
          </thead>
          <tbody>
            {(all ? sorted : sorted.slice(0, FEW)).map((entry) => {
              const { provider_id, model_id, totals } = entry;
              const share = ratio(tokenCount(totals.tokens), total);
              // Reading the list of models is a call without a model.
              const name = model_id === "" ? "Kiểm tra kết nối" : nameOf(entry);
              return (
                <tr key={`${provider_id}/${model_id}`}>
                  <th scope="row">{name}</th>
                  <td>{catalog.providers.find((provider) => provider.provider_id === provider_id)?.name ?? provider_id}</td>
                  <td data-number>{formatCount(totals.calls)}</td>
                  <td data-number>{totals.errors > 0 ? formatCount(totals.errors) : "-"}</td>
                  <td data-number>{formatCount(totals.tokens.input_tokens)}</td>
                  <td data-number>{formatCount(totals.tokens.output_tokens)}</td>
                  <td data-number>{model_id === "" ? "-" : cost(entry)}</td>
                  <td>
                    <div className={css.share}>
                      <Meter value={share} label={`Phần token của ${name}`} />
                      <span>{formatPercent(share)}</span>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </Table>
      )}
    </section>
  );
}
