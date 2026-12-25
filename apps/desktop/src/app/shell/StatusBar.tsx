import { MonitorPlay, Network } from "lucide-react";
import { useEffect, useState } from "react";
import { callPartner, callWords, useCalls, useMicrophone } from "@/entities/call";
import { providersInUse, trouble, useCatalog } from "@/entities/catalog";
import { useOverview } from "@/entities/overview";
import { serviceWords, useTroubledServices } from "@/entities/service";
import { useClient, type Overview } from "@/shared/api";
import { formatCount, formatGib, formatPercent, formatUsd } from "@/shared/lib/format";
import { useNavigation } from "@/shared/navigation";
import { Meter, State } from "@/shared/ui/State";
import { Wind } from "@/shared/ui/Wind";
import css from "./Shell.module.css";

function useClientStatus() {
  const client = useClient();
  const [status, setStatus] = useState(client.status);
  useEffect(() => client.onStatus(setStatus), [client]);
  return status;
}

function AgentState({ overview }: { overview: Overview }) {
  const { pending_approvals: waiting, running_sessions: running } = overview;
  if (waiting > 0) return <State tone="need">{waiting} việc chờ bạn cho phép</State>;
  if (running.length === 0) return <State tone="idle">Agent chính đang rảnh</State>;
  return <State tone="run">{running.length > 1 ? `${running.length} hội thoại đang chạy` : "Agent chính đang làm"}</State>;
}

function Orchestrations({ overview: { orchestrations } }: { overview: Overview }) {
  const go = useNavigation((navigation) => navigation.go);
  if (orchestrations.length === 0) return null;
  const sum = (key: "workers_running" | "workers_waiting") => orchestrations.reduce((total, run) => total + run[key], 0);
  const waiting = sum("workers_waiting");
  // One plan has one percentage; several plans do not add up to one.
  const progress = orchestrations.length === 1 ? orchestrations[0]?.progress : undefined;
  return (
    <button type="button" onClick={() => go("manage")}>
      <Network size={15} />
      {sum("workers_running")} worker đang làm{waiting > 0 && `, ${waiting} cần bạn`}
      {progress !== undefined && (
        <>
          <span>Kế hoạch {formatPercent(progress)}</span>
          <span className={css.plan}>
            <Meter value={progress} label="Tiến độ kế hoạch" />
          </span>
        </>
      )}
    </button>
  );
}

/** Who has the microphone now. */
function CallState() {
  const { active } = useCalls();
  const muted = useMicrophone((microphone) => microphone.muted);
  if (!active) return null;
  return (
    <span className={css.call} role="status">
      <Wind live={!muted} lines={3} />
      {callPartner(active)} {muted ? "không nghe, micro đang tắt" : callWords(active)}
    </span>
  );
}

function Providers() {
  const go = useNavigation((navigation) => navigation.go);
  const catalog = useCatalog();
  if (catalog.status !== "ready") return null;
  const used = providersInUse(catalog.data);
  const healthy = used.filter((provider) => trouble(provider) === undefined).length;
  return (
    <button type="button" onClick={() => go("gateway")}>
      <State tone={healthy < used.length ? "need" : "done"}>
        {healthy} trên {used.length} provider hoạt động
      </State>
    </button>
  );
}

/** Background services that are down; what depends on them fails until they are back. */
const Services = () =>
  useTroubledServices().map((service) => (
    <span key={service.name} role="status" title={service.reason}>
      <State tone={service.state === "failed" ? "stop" : "need"}>{serviceWords(service)}</State>
    </span>
  ));

/** The whole picture on one line; each part opens the page behind it. */
export function StatusBar() {
  const connection = useClientStatus();
  const go = useNavigation((navigation) => navigation.go);
  const overview = useOverview();
  // The user's own computer comes first; a virtual machine says more when one is on.
  const machine = overview && (overview.machines[1] ?? overview.machines[0]);

  return (
    <footer className={css.status}>
      {overview && (
        <button type="button" onClick={() => go("agent")}>
          <AgentState overview={overview} />
        </button>
      )}
      {overview && <Orchestrations overview={overview} />}
      <span className={css.gap} />
      <CallState />
      {connection !== "connected" && (
        <span role="status">
          <State tone="stop">{connection === "closed" ? "Đã ngắt kết nối" : "Mất kết nối, đang nối lại"}</State>
        </span>
      )}
      <Services />
      {machine && (
        <button type="button" onClick={() => go("machines")}>
          <MonitorPlay size={15} />
          {machine.name}: CPU {formatPercent(machine.cpu_ratio)}, RAM {formatGib(machine.memory_used_mib)}
        </button>
      )}
      <Providers />
      {overview && (
        <button type="button" onClick={() => go("gateway")}>
          Hôm nay {formatCount(overview.tokens_today)} token, {formatUsd(overview.cost_today_usd)}
        </button>
      )}
    </footer>
  );
}
