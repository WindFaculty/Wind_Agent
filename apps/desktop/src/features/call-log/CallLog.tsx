import { Fragment, useState } from "react";
import { useModelName, type Catalog } from "@/entities/catalog";
import { callerName, useCalls, type CallFilter } from "@/entities/usage";
import type { RoutingCause, UsageCall } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatCount, formatTimeSeconds, formatUsd, formatWhen } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { PageHead } from "@/shared/ui/Page";
import { Segmented } from "@/shared/ui/Segmented";
import { State } from "@/shared/ui/State";
import { Table } from "@/shared/ui/Table";
import css from "./CallLog.module.css";

const DAYS = 7;
const CAUSES: Record<RoutingCause, string> = {
  auto: "Auto model chọn",
  failover: "Model trước đó lỗi nên chuyển sang model này",
  escalation: "Việc khó hơn dự kiến nên chuyển lên model mạnh hơn",
  budget_downgrade: "Sắp hết ngân sách nên chuyển xuống model rẻ hơn",
};
const ALL = "";

function Details({ call }: { call: UsageCall }) {
  const nameOf = useModelName();
  const { routing, attempts, error, cost_usd, first_byte_ms } = call;
  return (
    <>
      {routing ? `${CAUSES[routing.cause]}${routing.note ? `: ${routing.note}` : ""}. ` : "Model được chỉ định sẵn. "}
      {attempts.length > 1 && `Đã thử lần lượt: ${attempts.map(nameOf).join(", ")}. `}
      {first_byte_ms !== undefined && `Chữ đầu tiên sau ${formatCount(first_byte_ms)} ms. `}
      {cost_usd === undefined ? "Chưa rõ chi phí. " : `Chi phí ${formatUsd(cost_usd)}. `}
      {error && <span role="note">Lỗi: {error}</span>}
    </>
  );
}

export function CallLog({ catalog }: { catalog: Catalog }) {
  const now = useNow();
  const nameOf = useModelName();
  const [providerId, setProviderId] = useState(ALL);
  const [only, setOnly] = useState<"all" | "failed">("all");
  const [openId, setOpenId] = useState<string>();
  const { busy, problem, act } = useAction();
  const filter: CallFilter = {
    ...(providerId !== ALL && { provider_id: providerId }),
    ...(only === "failed" && { ok: false }),
  };
  const { state, more } = useCalls(now, DAYS, filter);
  const providerName = (id: string) => catalog.providers.find((provider) => provider.provider_id === id)?.name ?? id;
  const next = state.status === "ready" ? state.data.next : undefined;

  return (
    <>
      <PageHead title="Log yêu cầu" lead={`${DAYS} ngày gần đây`}>
        <select
          className={css.filter}
          aria-label="Lọc theo provider"
          value={providerId}
          onChange={(event) => setProviderId(event.target.value)}
        >
          <option value={ALL}>Mọi provider</option>
          {catalog.providers.map(({ provider_id, name }) => (
            <option key={provider_id} value={provider_id}>
              {name}
            </option>
          ))}
        </select>
        <Segmented
          label="Lọc kết quả"
          value={only}
          options={[
            ["all", "Tất cả"],
            ["failed", "Chỉ lỗi"],
          ]}
          onChange={setOnly}
        />
      </PageHead>
      {state.status === "error" ? (
        <p role="alert">
          Không đọc được log: {state.error.message} <Button onClick={state.retry}>Thử lại</Button>
        </p>
      ) : state.status === "loading" ? (
        <p>Đang đọc log.</p>
      ) : (
        <Table>
          <thead>
            <tr>
              <th>Lúc</th>
              <th>Ai gọi</th>
              <th>Model</th>
              <th>Provider</th>
              <th data-number>Token vào</th>
              <th data-number>Token ra</th>
              <th data-number>Thời gian</th>
              <th>Kết quả</th>
            </tr>
          </thead>
          <tbody>
            {state.data.calls.length === 0 && (
              <tr>
                <td colSpan={8}>Không có yêu cầu nào khớp bộ lọc.</td>
              </tr>
            )}
            {state.data.calls.map((call) => {
              const open = call.call_id === openId;
              const day = formatWhen(call.started_ms, now);
              const time = formatTimeSeconds(call.started_ms);
              return (
                <Fragment key={call.call_id}>
                  <tr>
                    <td>
                      <button
                        type="button"
                        data-link
                        aria-expanded={open}
                        onClick={() => setOpenId(open ? undefined : call.call_id)}
                      >
                        {day.includes("/") ? `${day} ${time}` : time}
                      </button>
                    </td>
                    <td>{callerName(call.caller)}</td>
                    {/* Reading the list of models is a call without a model. */}
                    <td>{call.model_id === "" ? "-" : nameOf(call)}</td>
                    <td>{providerName(call.provider_id)}</td>
                    <td data-number>{call.usage ? formatCount(call.usage.input_tokens) : "-"}</td>
                    <td data-number>{call.usage ? formatCount(call.usage.output_tokens) : "-"}</td>
                    <td data-number>{call.duration_ms === undefined ? "-" : `${formatCount(call.duration_ms)} ms`}</td>
                    <td>
                      <State tone={call.ok ? "done" : "need"}>{call.ok ? "Thành công" : "Có lỗi"}</State>
                    </td>
                  </tr>
                  {open && (
                    <tr>
                      <td colSpan={8}>
                        <Details call={call} />
                      </td>
                    </tr>
                  )}
                </Fragment>
              );
            })}
          </tbody>
        </Table>
      )}
      {problem && <p role="alert">{problem}</p>}
      {next !== undefined && (
        <Button className={css.more} disabled={busy} onClick={() => void act(() => more(next))}>
          Xem thêm
        </Button>
      )}
    </>
  );
}
