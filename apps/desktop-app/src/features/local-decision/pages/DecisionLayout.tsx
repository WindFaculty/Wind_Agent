import { Outlet } from "react-router";
import { useDesktopQuery } from "../../../shared/ipc/client";
import type { LocalModelStatus } from "../../../shared/types/localDecision";
import { AsyncBoundary, Badge, ReadingValue, TabNav } from "../../../shared/ui";
import { readNum, runtimeStateLabel, runtimeStateTone } from "../format";

const TABS = [
  { to: "/local-decision/overview", label: "Overview" },
  { to: "/local-decision/decisions", label: "Decisions" },
  { to: "/local-decision/logs", label: "Logs" },
  { to: "/local-decision/performance", label: "Performance" },
  { to: "/local-decision/runtime", label: "Runtime" },
  { to: "/local-decision/benchmarks", label: "Benchmarks" },
];

/**
 * Local Decision section shell (`wind_agent_v1.md` section 15). The header is
 * deliberately engine-agnostic: it renders whatever runtime the contract
 * reports, including "not configured".
 */
export function DecisionLayout() {
  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex items-start gap-3 px-6 pt-4">
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-[19px] font-bold tracking-tight text-heading">Local Decision Model</h1>
          <p className="mt-0.5 text-xs text-muted">
            Fast tool, browser, desktop and UI decisions on this machine; the cloud model keeps main reasoning.
          </p>
        </div>
        <DecisionStatusChip />
      </header>
      <TabNav items={TABS} className="mt-3 px-6" />
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex max-w-[1500px] flex-col gap-5 px-6 py-5">
          <Outlet />
        </div>
      </div>
    </div>
  );
}

function DecisionStatusChip() {
  const query = useDesktopQuery("decision_status_get", undefined, { refetchIntervalMs: 30_000 });
  return (
    <AsyncBoundary
      query={query}
      className="max-w-[440px]"
      skeleton={<span className="text-[11px] text-subtle">checking model…</span>}
      errorTitle="Local model status"
    >
      {(status) => <StatusChip status={status} />}
    </AsyncBoundary>
  );
}

function StatusChip({ status }: { status: LocalModelStatus }) {
  const model = status.configured ? status.modelName ?? "unknown model" : "not configured";
  const quantization = status.configured ? status.quantization ?? "unknown quantization" : "no runtime selected";
  return (
    <div className="flex flex-col items-end gap-1">
      <div className="flex flex-wrap items-center justify-end gap-1.5">
        <Badge tone={runtimeStateTone(status.state)} dot>
          {runtimeStateLabel(status.state)}
        </Badge>
        <span className="font-mono text-[11px] text-text">{model}</span>
        <span className="font-mono text-[11px] text-muted">{quantization}</span>
      </div>
      <div className="flex flex-wrap items-center justify-end gap-1.5 font-mono text-[10.5px] text-muted">
        <span>{status.runtime ?? "runtime not selected"}</span>
        <span>·</span>
        <span>
          ctx{" "}
          <ReadingValue
            value={readNum(status.contextWindow, "the runtime did not report a context window")}
            render={(value) => value.toLocaleString()}
          />
        </span>
        <span>·</span>
        <span>
          VRAM{" "}
          <ReadingValue
            value={readNum(status.vramMb, "the runtime did not report VRAM capacity")}
            render={(value) => `${value.toLocaleString()} MB`}
          />
        </span>
      </div>
    </div>
  );
}
