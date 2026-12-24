import { useMetrics } from "@/entities/machine";
import type { VmMetricSample } from "@/shared/api";
import { formatGb, formatPercent, formatRate } from "@/shared/lib/format";
import { PaneSection } from "@/shared/ui/Pane";
import { Meter } from "@/shared/ui/State";
import css from "./MachineUsage.module.css";

/** `values` are shares of the height, 0 to 1. The number beside it says the same in words. */
function Sparkline({ values }: { values: number[] }) {
  if (values.length < 2) return null;
  const points = values.map((value, at) => `${(at / (values.length - 1)) * 100},${32 - value * 30}`).join(" ");
  return (
    <svg className={css.spark} viewBox="0 0 100 34" preserveAspectRatio="none" aria-hidden="true">
      <polygon points={`0,34 ${points} 100,34`} />
      <polyline points={points} />
    </svg>
  );
}

const received = (sample: VmMetricSample) => sample.network_received_bytes_per_s;
const known = (samples: VmMetricSample[], read: (sample: VmMetricSample) => number | undefined): number[] =>
  samples.flatMap((sample) => read(sample) ?? []);

/** Use of a machine over the last minutes. What the host does not measure is left out. */
export function MachineUsage({ machineId, name }: { machineId: string; name: string }) {
  const state = useMetrics(machineId);
  const samples = state.status === "ready" ? state.data : [];
  const last = samples.at(-1);
  const network = known(samples, received);
  const busiest = Math.max(...network, 1);
  return (
    <PaneSection>
      <h3>{name}</h3>
      {state.status === "error" && <p role="alert">Không đo được: {state.error.message}</p>}
      {state.status === "ready" && !last && <p className={css.muted}>Máy đang tắt hoặc chưa có số liệu.</p>}
      {last?.cpu_ratio !== undefined && (
        <div className={css.gauge}>
          <span>CPU</span>
          <b>{formatPercent(last.cpu_ratio)}</b>
          <Sparkline values={known(samples, (sample) => sample.cpu_ratio)} />
        </div>
      )}
      {last?.memory_used_bytes !== undefined && last.memory_total_bytes ? (
        <div className={css.gauge}>
          <span>RAM</span>
          <b>
            {formatGb(last.memory_used_bytes)} trên {formatGb(last.memory_total_bytes)}
          </b>
          <Sparkline
            values={known(samples, (sample) => (sample.memory_used_bytes ?? 0) / (sample.memory_total_bytes || 1))}
          />
        </div>
      ) : null}
      {last && received(last) !== undefined && (
        <div className={css.gauge}>
          <span>Mạng nhận</span>
          <b>{formatRate(received(last) ?? 0)}</b>
          <Sparkline values={network.map((value) => value / busiest)} />
        </div>
      )}
      {last?.disk_used_bytes !== undefined && last.disk_total_bytes ? (
        <div className={css.gauge}>
          <span>Ổ đĩa</span>
          <b>
            {formatGb(last.disk_used_bytes)} trên {formatGb(last.disk_total_bytes)}
          </b>
          <Meter value={last.disk_used_bytes / last.disk_total_bytes} label="Ổ đĩa đã dùng" />
        </div>
      ) : null}
    </PaneSection>
  );
}
