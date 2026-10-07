import { useDesktopQuery } from "../../../shared/ipc/client";
import type { BenchmarkRun } from "../../../shared/types/localDecision";
import {
  AsyncBoundary,
  BarChart,
  ChartFrame,
  DataTable,
  EmptyState,
  PageHeader,
  Skeleton,
  type Column,
} from "../../../shared/ui";
import { benchmarkTps, bytes, ratio, since } from "../format";

export function BenchmarksPage() {
  const query = useDesktopQuery("decision_benchmarks_list", undefined);

  return (
    <>
      <PageHeader
        title="Benchmarks"
        description="Runtime candidates measured on this machine. Read-only: the UI never picks the engine."
      />
      <AsyncBoundary
        query={query}
        isEmpty={(runs) => runs.length === 0}
        empty={
          <EmptyState
            icon="gauge"
            title="No benchmark runs"
            description="Run the Wave C benchmark to compare llama.cpp against the custom Rust/CUDA prototype."
          />
        }
        skeleton={<Skeleton variant="table" />}
      >
        {(runs) => <BenchmarksBody runs={runs} />}
      </AsyncBoundary>
    </>
  );
}

function BenchmarksBody({ runs }: { runs: BenchmarkRun[] }) {
  const comparison = comparisonRuns(runs);
  const columns: Column<BenchmarkRun>[] = [
    { key: "at", header: "Run", mono: true, sortable: true, sortValue: (run) => run.at, render: (run) => since(run.at) },
    { key: "model", header: "Model", render: (run) => run.model },
    { key: "runtime", header: "Runtime", render: (run) => run.runtime },
    {
      key: "load",
      header: "Load time",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (run) => run.loadTimeMs,
      render: (run) => `${run.loadTimeMs.toLocaleString()} ms`,
    },
    { key: "vram", header: "VRAM", align: "right", mono: true, sortable: true, sortValue: (run) => run.vramMb, render: (run) => bytes(run.vramMb) },
    { key: "ram", header: "RAM", align: "right", mono: true, sortable: true, sortValue: (run) => run.ramMb, render: (run) => bytes(run.ramMb) },
    { key: "prefill", header: "Prefill", align: "right", mono: true, sortable: true, sortValue: (run) => run.prefillTps, render: (run) => benchmarkTps(run.prefillTps) },
    { key: "decode", header: "Decode", align: "right", mono: true, sortable: true, sortValue: (run) => run.decodeTps, render: (run) => benchmarkTps(run.decodeTps) },
    {
      key: "latency",
      header: "Decision P50",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (run) => run.decisionLatencyP50Ms,
      render: (run) => `${run.decisionLatencyP50Ms} ms`,
    },
    {
      key: "toolAccuracy",
      header: "Tool accuracy",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (run) => run.toolSelectionAccuracy,
      render: (run) => ratio(run.toolSelectionAccuracy),
    },
    {
      key: "browserAccuracy",
      header: "Browser accuracy",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (run) => run.browserActionAccuracy,
      render: (run) => ratio(run.browserActionAccuracy),
    },
    {
      key: "stability",
      header: "Stability",
      align: "right",
      mono: true,
      sortable: true,
      sortValue: (run) => run.stabilityScore,
      render: (run) => ratio(run.stabilityScore),
    },
    { key: "cpu", header: "CPU", align: "right", mono: true, sortable: true, sortValue: (run) => run.cpuPct, render: (run) => `${run.cpuPct}%` },
    { key: "gpu", header: "GPU", align: "right", mono: true, sortable: true, sortValue: (run) => run.gpuPct, render: (run) => `${run.gpuPct}%` },
  ];

  return (
    <>
      {comparison.length >= 2 ? (
        <div className="grid grid-cols-1 gap-4 xl:grid-cols-2">
          <ChartFrame title="Decode throughput (tok/s)">
            <BarChart
              data={comparison.map((run, index) => ({
                label: label(run),
                value: run.decodeTps,
                tone: index === 0 ? "accent" : "info",
                hint: `${run.runtime} · ${run.model}`,
              }))}
              valueFormat={(value) => value.toFixed(1)}
            />
          </ChartFrame>
          <ChartFrame title="Decision latency P50 (ms)">
            <BarChart
              data={comparison.map((run, index) => ({
                label: label(run),
                value: run.decisionLatencyP50Ms,
                tone: index === 0 ? "accent" : "bad",
                hint: `${run.runtime} · ${run.model}`,
              }))}
              valueFormat={(value) => `${Math.round(value)} ms`}
            />
          </ChartFrame>
        </div>
      ) : null}

      <DataTable dense columns={columns} rows={runs} rowKey={(run) => run.id} />
    </>
  );
}

/** The two most recent distinct runtimes, in run order — no engine hard-coded. */
function comparisonRuns(runs: BenchmarkRun[]): BenchmarkRun[] {
  const first = runs[0];
  if (!first) return [];
  const other = runs.find((run) => run.runtime !== first.runtime);
  return other ? [first, other] : [];
}

function label(run: BenchmarkRun): string {
  const quantization = /\(([^)]+)\)/.exec(run.model)?.[1] ?? run.model;
  return `${run.runtime} ${quantization}`;
}
