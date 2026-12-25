import { useModelName } from "@/entities/catalog";
import { callerName, tokenCount } from "@/entities/usage";
import type { UsageCall } from "@/shared/api";
import { formatCount, formatTimeSeconds, formatWhen } from "@/shared/lib/format";
import { State } from "@/shared/ui/State";
import { Table } from "@/shared/ui/Table";
import css from "./Dashboard.module.css";

const FEW = 8;

/** The newest calls; the log has all of them. */
export function RecentCalls({ calls, words, onOpen }: { calls: readonly UsageCall[]; words: string; onOpen(): void }) {
  const nameOf = useModelName();
  return (
    <section>
      <header className={css.title}>
        <h2>Yêu cầu gần nhất, {words}</h2>
        <button type="button" data-link onClick={onOpen}>
          Mở log
        </button>
      </header>
      {calls.length === 0 ? (
        <p className={css.muted}>Chưa có yêu cầu nào trong khoảng này.</p>
      ) : (
        <Table>
          <thead>
            <tr>
              <th>Lúc</th>
              <th>Ai gọi</th>
              <th>Model</th>
              <th data-number>Token</th>
              <th data-number>Thời gian</th>
              <th>Kết quả</th>
            </tr>
          </thead>
          <tbody>
            {calls.slice(0, FEW).map((call) => {
              const day = formatWhen(call.started_ms);
              return (
                <tr key={call.call_id}>
                  <td>{day.includes("/") ? `${day} ${formatTimeSeconds(call.started_ms)}` : formatTimeSeconds(call.started_ms)}</td>
                  <td className={css.wrap}>{callerName(call.caller)}</td>
                  <td>{call.model_id === "" ? "Kiểm tra kết nối" : nameOf(call)}</td>
                  <td data-number>{call.usage ? formatCount(tokenCount(call.usage)) : "-"}</td>
                  <td data-number>{call.duration_ms === undefined ? "-" : `${formatCount(call.duration_ms)} ms`}</td>
                  <td title={call.error}>
                    <State tone={call.ok ? "done" : "need"}>{call.ok ? "Thành công" : "Có lỗi"}</State>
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
