import type { Provider } from "@/shared/api";
import { formatTime } from "@/shared/lib/format";
import { State } from "@/shared/ui/State";
import { trouble } from "./model";

/** Whether a provider can be called now, in words. */
export function ProviderCondition({ provider }: { provider: Provider }) {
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
