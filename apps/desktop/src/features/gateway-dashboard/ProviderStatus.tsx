import { ProviderCondition, providersInUse, QuotaMeter, testable, testProviders, trouble, type Catalog } from "@/entities/catalog";
import { tokenCount } from "@/entities/usage";
import { useClient, type UsageProviderTotals } from "@/shared/api";
import { formatCount } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Table } from "@/shared/ui/Table";
import css from "./Dashboard.module.css";
import { byTokens, NOTHING } from "./figures";

interface Props {
  catalog: Catalog;
  used: UsageProviderTotals[];
  words: string;
  onOpen(): void;
}

/** Every provider that can be called: those in trouble first, then the most used. */
export function ProviderStatus({ catalog, used, words, onOpen }: Props) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const inUse = providersInUse(catalog);
  const rows = inUse
    .map((provider) => ({
      provider,
      totals: used.find((entry) => entry.provider_id === provider.provider_id)?.totals ?? NOTHING,
      bad: trouble(provider) !== undefined,
    }))
    .toSorted((a, b) => Number(b.bad) - Number(a.bad) || byTokens(a, b));
  const limited = inUse.some((provider) => provider.quota);
  return (
    <section>
      <header className={css.title}>
        <h2>Provider, {words}</h2>
        {testable(catalog).length > 0 && (
          <button type="button" data-link disabled={busy} onClick={() => void act(() => testProviders(client, catalog))}>
            {busy ? "Đang kiểm tra" : "Kiểm tra tất cả"}
          </button>
        )}
        <button type="button" data-link onClick={onOpen}>
          Quản lý provider
        </button>
      </header>
      {problem && <p role="alert">Không kiểm tra được: {problem}</p>}
      {rows.length === 0 ? (
        <p className={css.muted}>Chưa có provider nào dùng được. Nhập khóa ở tab Provider.</p>
      ) : (
        <Table>
          <thead>
            <tr>
              <th>Provider</th>
              <th>Tình trạng</th>
              <th data-number>Độ trễ</th>
              <th data-number>Yêu cầu</th>
              <th data-number>Token</th>
              {limited && <th className={css.quota}>Hạn mức</th>}
            </tr>
          </thead>
          <tbody>
            {rows.map(({ provider, totals }) => (
              <tr key={provider.provider_id}>
                <th scope="row">{provider.name}</th>
                <td className={css.wrap}>
                  <ProviderCondition provider={provider} />
                </td>
                <td data-number>{provider.latency_ms === undefined ? "-" : `${formatCount(provider.latency_ms)} ms`}</td>
                <td data-number>{totals.calls > 0 ? formatCount(totals.calls) : "-"}</td>
                <td data-number>{totals.calls > 0 ? formatCount(tokenCount(totals.tokens)) : "-"}</td>
                {limited && (
                  <td className={css.quota}>
                    <QuotaMeter provider={provider} />
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </Table>
      )}
    </section>
  );
}
