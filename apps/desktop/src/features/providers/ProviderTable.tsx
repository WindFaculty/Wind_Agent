import { Plus } from "lucide-react";
import { useState } from "react";
import { QuotaMeter, trouble, type Catalog } from "@/entities/catalog";
import { useClient, type CodexLimitWindow, type Provider } from "@/shared/api";
import { formatCount, formatTime } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { PageHead } from "@/shared/ui/Page";
import { State } from "@/shared/ui/State";
import { Switch } from "@/shared/ui/Switch";
import { Table } from "@/shared/ui/Table";
import { AccountLimits } from "./AccountLimits";
import { ProviderDialog } from "./ProviderDialog";
import { useCredential } from "./useCredential";

function Condition({ provider }: { provider: Provider }) {
  const { enabled, health } = provider;
  if (!enabled) return <State tone="idle">Đang tắt</State>;
  const reason = trouble(provider);
  if (reason === undefined)
    return health.state === "unknown" ? <State tone="idle">Chưa kiểm tra</State> : <State tone="done">Hoạt động</State>;
  return (
    <State tone={health.state === "open" ? "stop" : "need"}>
      {reason}
      {health.retry_at_ms !== undefined && `, mở lại lúc ${formatTime(health.retry_at_ms)}`}
    </State>
  );
}

interface RowProps {
  provider: Provider;
  on: number;
  total: number;
  onEdit(): void;
  onModels(): void;
}

function Row({ provider, on, total, onEdit, onModels }: RowProps) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const credential = useCredential(provider);
  const [limits, setLimits] = useState<CodexLimitWindow[]>([]);
  const { provider_id, name, enabled, latency_ms, auth, credential_saved, revision } = provider;
  const issue = problem ?? credential.problem;
  const test = async () => {
    const { ok, error, codex_limits } = await client.provider.test({ provider_id });
    if (!ok) throw new Error(error ?? "Provider không trả lời.");
    setLimits(codex_limits);
  };
  return (
    <>
      <tr>
        <th scope="row">
          <button type="button" onClick={onEdit} title={`Mở ${name}`}>
            {name}
          </button>
        </th>
        <td>
          <Condition provider={provider} />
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
          <td colSpan={8} role="alert">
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
  const { providers, models } = catalog;
  const open = providers.find((provider) => provider.provider_id === openId);
  return (
    <>
      <PageHead title="Provider" lead="Tắt một provider thì mọi model của nó ngừng được dùng.">
        <Button tone="primary" onClick={() => setOpenId(null)}>
          <Plus aria-hidden />
          Thêm provider
        </Button>
      </PageHead>
      <Table>
        <thead>
          <tr>
            <th>Provider</th>
            <th>Tình trạng</th>
            <th data-number>Độ trễ</th>
            <th>Khóa hoặc tài khoản</th>
            <th>Hạn mức đã dùng</th>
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
