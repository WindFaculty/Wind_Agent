import { Plus } from "lucide-react";
import { useState } from "react";
import { ProviderCondition, QuotaMeter, testable, testProviders, type Catalog } from "@/entities/catalog";
import { tokenCount, useUsage } from "@/entities/usage";
import { useClient, type CodexLimitWindow, type Provider, type UsageTotals } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatCount, formatUsd } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { PageHead } from "@/shared/ui/Page";
import { Switch } from "@/shared/ui/Switch";
import { Table } from "@/shared/ui/Table";
import { AccountLimits } from "./AccountLimits";
import { ProviderDialog } from "./ProviderDialog";
import css from "./ProviderTable.module.css";
import { useCredential } from "./useCredential";

/** "api.openai.com" of the address; the address itself when it has no host. */
const host = (address: string): string => (URL.canParse(address) && new URL(address).host) || address;

interface RowProps {
  provider: Provider;
  on: number;
  total: number;
  /** Calls of today; undefined when there were none. */
  used: UsageTotals | undefined;
  limits: CodexLimitWindow[];
  onLimits(limits: CodexLimitWindow[]): void;
  onEdit(): void;
  onModels(): void;
}

function Row({ provider, on, total, used, limits, onLimits, onEdit, onModels }: RowProps) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const credential = useCredential(provider);
  const { provider_id, name, enabled, latency_ms, auth, credential_saved, revision, base_url } = provider;
  const issue = problem ?? credential.problem;
  const test = async () => {
    const { ok, error, codex_limits } = await client.provider.test({ provider_id });
    if (!ok) throw new Error(error ?? "Provider không trả lời.");
    onLimits(codex_limits);
  };
  return (
    <>
      <tr>
        <th scope="row">
          <button type="button" onClick={onEdit} title={`Mở ${name}`}>
            {name}
          </button>
          <span className={css.address}>{host(base_url)}</span>
        </th>
        <td className={css.condition}>
          <ProviderCondition provider={provider} />
        </td>
        <td data-number>{latency_ms === undefined ? "-" : `${formatCount(latency_ms)} ms`}</td>
        <td>
          {auth === "none" ? (
            "Không cần"
          ) : credential_saved ? (
            credential.words.short
          ) : (
            <button type="button" data-link disabled={credential.busy} onClick={credential.ask}>
              {credential.busy ? credential.words.waiting : credential.words.ask}
            </button>
          )}
        </td>
        <td>
          {credential_saved && limits.length > 0 ? <AccountLimits limits={limits} /> : <QuotaMeter provider={provider} />}
        </td>
        <td data-number className={css.extra}>
          {used ? formatCount(used.calls) : "-"}
        </td>
        <td data-number>{used ? formatCount(tokenCount(used.tokens)) : "-"}</td>
        <td data-number className={css.extra}>
          {used ? formatUsd(used.cost_usd) : "-"}
        </td>
        <td>
          <button type="button" data-link onClick={onModels}>
            {on} trên {total} bật
          </button>
        </td>
        <td>
          <button type="button" data-link disabled={busy} onClick={() => void act(test)}>
            {busy ? "Đang kiểm tra" : "Kiểm tra"}
          </button>
        </td>
        <td>
          <Switch
            label={`${enabled ? "Tắt" : "Bật"} ${name}`}
            on={enabled}
            disabled={busy}
            onChange={(next) =>
              void act(() => client.provider.enabled.set({ provider_id, enabled: next, expected_revision: revision }))
            }
          />
        </td>
      </tr>
      {issue && (
        <tr>
          <td colSpan={11} role="alert">
            {name}: {issue}
          </td>
        </tr>
      )}
    </>
  );
}

export function ProviderTable({ catalog, onModels }: { catalog: Catalog; onModels(provider: Provider): void }) {
  // The id of the provider shown in the dialog; null adds a new one.
  const [openId, setOpenId] = useState<string | null>();
  const [limits, setLimits] = useState<ReadonlyMap<string, CodexLimitWindow[]>>(new Map());
  const client = useClient();
  const { busy, problem, act } = useAction();
  const usage = useUsage(useNow(), 1);
  const { providers, models } = catalog;
  const used = new Map(usage.status === "ready" ? usage.data.providers.map((entry) => [entry.provider_id, entry.totals]) : []);
  const testAll = async () => {
    const results = await testProviders(client, catalog);
    setLimits(new Map([...results].map(([id, { codex_limits }]) => [id, codex_limits])));
  };
  const open = providers.find((provider) => provider.provider_id === openId);
  return (
    <>
      <PageHead title="Provider" lead="Tắt một provider thì mọi model của nó ngừng được dùng. Yêu cầu, token và chi phí tính từ đầu ngày hôm nay.">
        <Button disabled={busy || testable(catalog).length === 0} onClick={() => void act(testAll)}>
          {busy ? "Đang kiểm tra" : "Kiểm tra tất cả"}
        </Button>
        <Button tone="primary" onClick={() => setOpenId(null)}>
          <Plus aria-hidden />
          Thêm provider
        </Button>
      </PageHead>
      {problem && <p role="alert">Không kiểm tra được: {problem}</p>}
      <Table>
        <thead>
          <tr>
            <th>Provider</th>
            <th>Tình trạng</th>
            <th data-number>Độ trễ</th>
            <th>Khóa hoặc tài khoản</th>
            <th>Hạn mức đã dùng</th>
            <th data-number className={css.extra}>
              Yêu cầu
            </th>
            <th data-number>Token</th>
            <th data-number className={css.extra}>
              Chi phí
            </th>
            <th>Model</th>
            <th aria-label="Kiểm tra" />
            <th>Bật</th>
          </tr>
        </thead>
        <tbody>
          {providers.map((provider) => {
            const own = models.filter((model) => model.provider_id === provider.provider_id);
            return (
              <Row
                key={provider.provider_id}
                provider={provider}
                on={own.filter((model) => model.enabled).length}
                total={own.length}
                used={used.get(provider.provider_id)}
                limits={limits.get(provider.provider_id) ?? []}
                onLimits={(found) => setLimits((old) => new Map(old).set(provider.provider_id, found))}
                onEdit={() => setOpenId(provider.provider_id)}
                onModels={() => onModels(provider)}
              />
            );
          })}
        </tbody>
      </Table>
      {(openId === null || open) && <ProviderDialog provider={open} onClose={() => setOpenId(undefined)} />}
    </>
  );
}
