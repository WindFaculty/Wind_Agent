import { useMemo, useState, type ReactNode } from "react";
import { compact } from "../../../lib/format";
import { useDesktopQuery } from "../../../shared/ipc/client";
import type { RequestResult, RouterRequestDetail, RouterRequestSummary } from "../../../shared/types/router";
import {
  AsyncBoundary,
  Badge,
  Card,
  CodeBlock,
  DataTable,
  Drawer,
  EmptyState,
  Input,
  KV,
  PageHeader,
  ReadingValue,
  Section,
  Select,
  Skeleton,
  type Column,
} from "../../../shared/ui";
import { readNum, resultTone, since, timestamp, truncate } from "../format";

const RESULT_OPTIONS = [
  { label: "All results", value: "" },
  { label: "Success", value: "success" },
  { label: "Error", value: "error" },
  { label: "Cancelled", value: "cancelled" },
];

const SESSION_PLACEHOLDER = "sess-a1b2c3";

const ALL_PROVIDERS_OPTION = [{ label: "All providers", value: "" }];

interface RequestFilters {
  providerId: string;
  result: string;
  model: string;
  sessionId: string;
}

const EMPTY_FILTERS: RequestFilters = { providerId: "", result: "", model: "", sessionId: "" };

/** Request trace table + inspect drawer (`wind_agent_v1.md` section 14, Request Trace). */
export function RequestsPage() {
  const [filters, setFilters] = useState<RequestFilters>(EMPTY_FILTERS);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const providers = useDesktopQuery("router_providers_list", undefined);
  const query = useDesktopQuery("router_requests_list", {
    query: {
      providerId: filters.providerId || undefined,
      result: filters.result ? (filters.result as RequestResult) : undefined,
      model: filters.model.trim() || undefined,
      sessionId: filters.sessionId.trim() || undefined,
    },
  });

  const providerOptions = useMemo(
    () => [
      { label: "All providers", value: "" },
      ...(providers.data ?? []).map((provider) => ({ label: provider.label, value: provider.id })),
    ],
    [providers.data],
  );

  const providerLabels = useMemo(() => new Map((providers.data ?? []).map((provider) => [provider.id, provider.label])), [providers.data]);

  const columns = useMemo<Column<RouterRequestSummary>[]>(
    () => [
      { key: "at", header: "Time", mono: true, sortable: true, sortValue: (request) => request.at, render: (request) => since(request.at) },
      { key: "id", header: "Request", mono: true, render: (request) => request.id },
      {
        key: "provider",
        header: "Provider",
        mono: true,
        render: (request) => providerLabels.get(request.providerId) ?? request.providerId,
      },
      { key: "model", header: "Model", mono: true, render: (request) => request.model },
      { key: "session", header: "Session", mono: true, render: (request) => request.sessionId ?? "—" },
      {
        key: "result",
        header: "Result",
        render: (request) => (
          <span className="inline-flex items-center gap-1.5">
            <Badge tone={resultTone(request.result)}>{request.result}</Badge>
            {request.retries > 0 ? <Badge tone="warn">retry ×{request.retries}</Badge> : null}
            {request.fallback ? <Badge tone="info">fallback</Badge> : null}
          </span>
        ),
      },
      {
        key: "duration",
        header: "Duration",
        align: "right",
        mono: true,
        sortable: true,
        sortValue: (request) => request.durationMs ?? -1,
        render: (request) => <Known value={request.durationMs} reason="no duration recorded" render={(value) => `${Math.round(value)} ms`} />,
      },
      {
        key: "tokens",
        header: "Tokens",
        align: "right",
        mono: true,
        render: (request) => (
          <span>
            {compact(request.inputTokens)} in · {compact(request.outputTokens)} out
          </span>
        ),
      },
      {
        key: "cost",
        header: "Cost",
        align: "right",
        mono: true,
        sortable: true,
        sortValue: (request) => request.costUsd ?? -1,
        render: (request) => <Known value={request.costUsd} reason="no cost recorded" render={(value) => `$${compact(value)}`} />,
      },
    ],
    [providerLabels],
  );

  return (
    <>
      <PageHeader title="Requests" description="Every router request with its provider, model, cost and outcome." />

      <Card dense>
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 xl:grid-cols-4">
          <AsyncBoundary
            query={providers}
            skeleton={
              <Select
                id="filter-provider"
                label="Provider"
                options={ALL_PROVIDERS_OPTION}
                value={filters.providerId}
                disabled
                onChange={() => undefined}
              />
            }
          >
            {() => (
              <Select
                id="filter-provider"
                label="Provider"
                options={providerOptions}
                value={filters.providerId}
                onChange={(event) => setFilters((current) => ({ ...current, providerId: event.target.value }))}
              />
            )}
          </AsyncBoundary>
          <Select
            id="filter-result"
            label="Result"
            options={RESULT_OPTIONS}
            value={filters.result}
            onChange={(event) => setFilters((current) => ({ ...current, result: event.target.value }))}
          />
          <Input
            id="filter-model"
            label="Model"
            placeholder="gpt-5.1"
            value={filters.model}
            onChange={(event) => setFilters((current) => ({ ...current, model: event.target.value }))}
          />
          <Input
            id="filter-session"
            label="Session"
            placeholder={SESSION_PLACEHOLDER}
            value={filters.sessionId}
            onChange={(event) => setFilters((current) => ({ ...current, sessionId: event.target.value }))}
          />
        </div>
      </Card>

      <AsyncBoundary
        query={query}
        isEmpty={(requests) => requests.length === 0}
        empty={<EmptyState icon="list" title="No requests match" description="Adjust the filters or wait for new router traffic." />}
        skeleton={<Skeleton variant="table" />}
      >
        {(requests) => (
          <DataTable dense columns={columns} rows={requests} rowKey={(request) => request.id} onRowClick={(request) => setSelectedId(request.id)} selectedKey={selectedId} />
        )}
      </AsyncBoundary>

      <RequestDrawer requestId={selectedId} onClose={() => setSelectedId(null)} />
    </>
  );
}

function Known({ value, reason, render = compact }: { value: number | null; reason: string; render?: (value: number) => ReactNode }) {
  return <ReadingValue value={readNum(value, reason)} render={render} />;
}

function RequestDrawer({ requestId, onClose }: { requestId: string | null; onClose: () => void }) {
  const query = useDesktopQuery("router_request_get", { query: { requestId: requestId ?? "" } }, { enabled: requestId != null });
  return (
    <Drawer open={requestId != null} onClose={onClose} title={requestId ?? "Request"} size={600}>
      <AsyncBoundary query={query} skeleton={<Skeleton variant="card" count={2} />}>
        {(detail) => <RequestDetail detail={detail} />}
      </AsyncBoundary>
    </Drawer>
  );
}

function RequestDetail({ detail }: { detail: RouterRequestDetail }) {
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-1.5">
        <Badge tone={resultTone(detail.result)}>{detail.result}</Badge>
        {detail.retries > 0 ? <Badge tone="warn">retries ×{detail.retries}</Badge> : null}
        {detail.fallback ? <Badge tone="info">fallback chain</Badge> : null}
      </div>

      <KV
        rows={[
          { label: "Request", value: detail.id, mono: true },
          { label: "Started", value: `${timestamp(detail.at)} (${since(detail.at)})` },
          { label: "Session", value: detail.sessionId ?? "unbound", mono: true },
          { label: "Agent", value: detail.agentId ?? "unbound", mono: true },
          { label: "Provider", value: detail.providerId, mono: true },
          { label: "Model", value: detail.model, mono: true },
          { label: "Credential", value: detail.credentialAlias ?? "(none)", mono: true },
          { label: "TTFT", value: <Known value={detail.ttftMs} reason="no TTFT recorded" render={(value) => `${Math.round(value)} ms`} /> },
          { label: "Duration", value: <Known value={detail.durationMs} reason="no duration recorded" render={(value) => `${Math.round(value)} ms`} /> },
          { label: "Input tokens", value: <Known value={detail.inputTokens} reason="no input tokens recorded" /> },
          { label: "Output tokens", value: <Known value={detail.outputTokens} reason="no output tokens recorded" /> },
          { label: "Cache tokens", value: <Known value={detail.cacheTokens} reason="no cache tokens recorded" /> },
          { label: "Cost", value: <Known value={detail.costUsd} reason="no cost recorded" render={(value) => `$${compact(value)}`} /> },
          { label: "Error", value: detail.errorCode ?? "—", mono: true },
        ]}
      />

      <Section title={`Attempts (${detail.attempts.length})`}>
        <ol className="flex flex-col gap-1.5">
          {detail.attempts.map((attempt) => (
            <li key={attempt.seq} className="flex flex-wrap items-center gap-2 rounded-md border border-line bg-surface-2 px-2.5 py-1.5 text-[11.5px]">
              <span className="font-mono text-subtle">#{attempt.seq}</span>
              <Badge tone={attempt.ok ? "ok" : "bad"}>{attempt.ok ? "ok" : "failed"}</Badge>
              <span className="font-mono text-text">{attempt.providerId}</span>
              <span className="font-mono text-muted">{attempt.model}</span>
              <span className="text-subtle">{attempt.credentialAlias ?? "(no credential)"}</span>
              <span className="ml-auto font-mono text-muted">
                {attempt.durationMs != null ? `${Math.round(attempt.durationMs)} ms` : "unknown"}
              </span>
              {attempt.errorCode ? <span className="font-mono text-bad">{attempt.errorCode}</span> : null}
            </li>
          ))}
        </ol>
      </Section>

      <Section title="Previews">
        {detail.requestPreview ? (
          <CodeBlock label="Request" code={truncate(detail.requestPreview)} />
        ) : (
          <div className="text-xs text-subtle">Request preview not captured.</div>
        )}
        {detail.responsePreview ? (
          <CodeBlock label="Response" code={truncate(detail.responsePreview)} className="mt-2" />
        ) : (
          <div className="mt-2 text-xs text-subtle">Response preview not captured (no completion payload).</div>
        )}
      </Section>
    </div>
  );
}
