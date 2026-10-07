import { useQueryClient } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { useDesktopEvents, useDesktopQuery } from "../../../shared/ipc/client";
import type { DecisionKind, DecisionRecord } from "../../../shared/types/localDecision";
import {
  AsyncBoundary,
  Badge,
  Card,
  CodeBlock,
  DataTable,
  Drawer,
  EmptyState,
  KV,
  PageHeader,
  ReadingValue,
  Section,
  Select,
  Skeleton,
  Switch,
  Tooltip,
  type Column,
} from "../../../shared/ui";
import { KIND_LABEL, KIND_OPTIONS, kindTone, preview, readNum, resultTone, since, timestamp } from "../format";

const LIVE_EVENTS = ["decision.request", "decision.result", "decision.fallback"] as const;

/** Decision trace table + detail drawer. */
export function DecisionsPage() {
  const client = useQueryClient();
  const [kind, setKind] = useState("");
  const [fallbackOnly, setFallbackOnly] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const query = useDesktopQuery("decision_records_list", {
    query: { kind: kind ? (kind as DecisionKind) : undefined },
  });

  useDesktopEvents(LIVE_EVENTS, () => {
    void client.invalidateQueries({ queryKey: ["decision_records_list"] });
  });

  const rows = useMemo(
    () => (query.data ?? []).filter((record) => !fallbackOnly || record.fallback),
    [query.data, fallbackOnly],
  );
  const selected = (query.data ?? []).find((record) => record.id === selectedId) ?? null;

  const columns = useMemo<Column<DecisionRecord>[]>(
    () => [
      {
        key: "at",
        header: "Time",
        mono: true,
        sortable: true,
        sortValue: (record) => record.at,
        render: (record) => since(record.at),
      },
      {
        key: "kind",
        header: "Kind",
        render: (record) => <Badge tone={kindTone(record.kind)}>{KIND_LABEL[record.kind]}</Badge>,
      },
      {
        key: "input",
        header: "Input",
        render: (record) => (
          <Tooltip content={preview(record.input, 220)}>
            <span className="block max-w-[260px] truncate text-left text-muted">{preview(record.input)}</span>
          </Tooltip>
        ),
      },
      {
        key: "output",
        header: "Output",
        render: (record) => (
          <Tooltip content={preview(record.output, 220)}>
            <span className="block max-w-[260px] truncate text-left text-muted">{preview(record.output)}</span>
          </Tooltip>
        ),
      },
      {
        key: "confidence",
        header: "Confidence",
        align: "right",
        mono: true,
        sortable: true,
        sortValue: (record) => record.confidence ?? -1,
        render: (record) => (
          <ReadingValue
            value={readNum(record.confidence, "the runtime did not report a confidence")}
            render={(value) => `${(value * 100).toFixed(0)}%`}
          />
        ),
      },
      {
        key: "latency",
        header: "Latency",
        align: "right",
        mono: true,
        sortable: true,
        sortValue: (record) => record.latencyMs,
        render: (record) => `${Math.round(record.latencyMs)} ms`,
      },
      {
        key: "fallback",
        header: "Fallback",
        render: (record) => (record.fallback ? <Badge tone="warn">fallback</Badge> : <span className="text-subtle">—</span>),
      },
      {
        key: "result",
        header: "Result",
        render: (record) => <Badge tone={resultTone(record.result)}>{record.result}</Badge>,
      },
    ],
    [],
  );

  return (
    <>
      <PageHeader
        title="Decisions"
        description="Every decision the local model produced, with input, output, confidence and outcome."
      />

      <Card dense>
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          <Select
            id="decision-kind"
            label="Kind"
            options={KIND_OPTIONS}
            value={kind}
            onChange={(event) => setKind(event.target.value)}
          />
          <div className="flex items-end gap-2 pb-1">
            <Switch checked={fallbackOnly} onChange={setFallbackOnly} label="Fallback only" />
            <span className="text-xs text-muted">Fallback only</span>
          </div>
        </div>
      </Card>

      <AsyncBoundary
        query={query}
        isEmpty={() => rows.length === 0}
        empty={
          <EmptyState
            icon="decision"
            title="No decisions match"
            description="Adjust the filters or wait for the local model to handle a request."
          />
        }
        skeleton={<Skeleton variant="table" />}
      >
        {() => (
          <DataTable
            dense
            columns={columns}
            rows={rows}
            rowKey={(record) => record.id}
            onRowClick={(record) => setSelectedId(record.id)}
            selectedKey={selectedId}
          />
        )}
      </AsyncBoundary>

      <Drawer
        open={selected != null}
        onClose={() => setSelectedId(null)}
        title={selected ? `Decision ${selected.id}` : "Decision"}
        size={620}
      >
        {selected ? <DecisionDetail record={selected} /> : null}
      </Drawer>
    </>
  );
}

function DecisionDetail({ record }: { record: DecisionRecord }) {
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-1.5">
        <Badge tone={kindTone(record.kind)}>{KIND_LABEL[record.kind]}</Badge>
        <Badge tone={resultTone(record.result)}>{record.result}</Badge>
        {record.fallback ? <Badge tone="warn">fallback</Badge> : null}
      </div>

      <KV
        rows={[
          { label: "Decision", value: record.id, mono: true },
          { label: "At", value: `${timestamp(record.at)} (${since(record.at)})` },
          {
            label: "Confidence",
            value: (
              <ReadingValue
                value={readNum(record.confidence, "the runtime did not report a confidence")}
                render={(value) => `${(value * 100).toFixed(1)}%`}
              />
            ),
          },
          { label: "Latency", value: `${Math.round(record.latencyMs)} ms`, mono: true },
          {
            label: "Fallback reason",
            value: record.fallback ? record.fallbackReason ?? "not recorded" : "—",
          },
        ]}
      />

      <Section title="Input">
        <CodeBlock label="Input" code={record.input} />
      </Section>
      <Section title="Output">
        <CodeBlock label="Output" code={record.output} />
      </Section>
    </div>
  );
}
