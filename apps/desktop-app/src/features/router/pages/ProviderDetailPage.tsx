import { useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Link, useParams } from "react-router";
import { compact } from "../../../lib/format";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { pushToast } from "../../../shared/state/uiStore";
import type {
  CredentialSummary,
  ProviderDetail,
  ProviderHealthEntry,
  ProviderModel,
  ProviderQuota,
  RouterRequestSummary,
} from "../../../shared/types/router";
import {
  AsyncBoundary,
  Badge,
  Button,
  Card,
  DataTable,
  EmptyState,
  Icon,
  IconButton,
  Input,
  KV,
  Modal,
  PageHeader,
  ProgressBar,
  ReadingValue,
  Skeleton,
  Tabs,
  type Column,
} from "../../../shared/ui";
import { credentialTone, healthTone, readNum, resultTone, since, timestamp } from "../format";

export function ProviderDetailPage() {
  const { providerId = "" } = useParams();
  const query = useDesktopQuery("router_provider_get", { query: { providerId } }, { enabled: providerId !== "" });

  return (
    <>
      <Link to="/router/providers" className="inline-flex w-fit items-center gap-1 text-[11px] font-medium text-accent hover:underline">
        <Icon name="chevron-left" size={12} />
        All providers
      </Link>
      <AsyncBoundary query={query} skeleton={<Skeleton variant="card" count={3} />}>
        {(detail) => <ProviderDetailView detail={detail} />}
      </AsyncBoundary>
    </>
  );
}

function ProviderDetailView({ detail }: { detail: ProviderDetail }) {
  const provider = detail.provider;
  const [tab, setTab] = useState("models");
  const [addCredentialOpen, setAddCredentialOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<CredentialSummary | null>(null);
  const client = useQueryClient();

  const selectProvider = useDesktopCommand("router_provider_select");
  const deleteCredential = useDesktopCommand("router_credential_delete");
  const requestsQuery = useDesktopQuery("router_requests_list", { query: { providerId: provider.id } });

  const invalidate = () => void client.invalidateQueries({ queryKey: ["router_provider_get"] });

  const setActive = () =>
    selectProvider.mutate(
      { query: { providerId: provider.id } },
      {
        onSuccess: () => pushToast(`"${provider.label}" set active`, "ok"),
        onError: (error) => pushToast(`Cannot set active — ${error.message}`, "bad"),
      },
    );

  const confirmDelete = () => {
    if (!deleteTarget) return;
    deleteCredential.mutate(
      { query: { providerId: provider.id, credentialId: deleteTarget.id } },
      {
        onSuccess: (result) => {
          pushToast(result.deleted ? `"${deleteTarget.alias}" deleted` : "Credential already removed", result.deleted ? "neutral" : "warn");
          setDeleteTarget(null);
          invalidate();
        },
        onError: (error) => pushToast(`Delete failed — ${error.message}`, "bad"),
      },
    );
  };

  return (
    <>
      <PageHeader
        title={provider.label}
        description={`${provider.kind} provider · ${detail.models.length} models · ${provider.enabled ? "enabled" : "disabled"}`}
        actions={
          <>
            <Badge tone={healthTone(provider.health)} dot>
              {provider.health}
            </Badge>
            <Button icon="check" loading={selectProvider.isPending} onClick={setActive}>
              Set active
            </Button>
          </>
        }
      />

      <Tabs
        items={[
          { id: "models", label: "Models", badge: detail.models.length },
          { id: "credentials", label: "Credentials", badge: detail.credentials.length },
          { id: "usage", label: "Usage" },
          { id: "health", label: "Health" },
          { id: "requests", label: "Requests", badge: requestsQuery.data?.length },
        ]}
        value={tab}
        onValueChange={setTab}
      />

      {tab === "models" ? <ModelsTab models={detail.models} /> : null}
      {tab === "credentials" ? (
        <CredentialsTab
          credentials={detail.credentials}
          onAdd={() => setAddCredentialOpen(true)}
          onDelete={(credential) => setDeleteTarget(credential)}
        />
      ) : null}
      {tab === "usage" ? <UsageTab quota={detail.quota} /> : null}
      {tab === "health" ? <HealthTab entry={detail.healthEntry} /> : null}
      {tab === "requests" ? <ProviderRequestsTab query={requestsQuery} /> : null}

      <AddCredentialModal open={addCredentialOpen} providerId={provider.id} onClose={() => setAddCredentialOpen(false)} />
      <Modal
        open={deleteTarget != null}
        onClose={() => setDeleteTarget(null)}
        title="Delete credential"
        footer={
          <>
            <Button onClick={() => setDeleteTarget(null)}>Cancel</Button>
            <Button variant="danger" loading={deleteCredential.isPending} onClick={confirmDelete}>
              Delete
            </Button>
          </>
        }
      >
        <p className="text-[13px] leading-relaxed text-text">
          Delete <span className="font-mono text-heading">{deleteTarget?.alias}</span>? Requests fail over to another credential
          until a new one is saved.
        </p>
      </Modal>
    </>
  );
}

function known(value: number | null, reason: string, render: (value: number) => ReactNode = compact): ReactNode {
  return <ReadingValue value={readNum(value, reason)} render={render} />;
}

const MODEL_COLUMNS: Column<ProviderModel>[] = [
  {
    key: "id",
    header: "Model",
    sortable: true,
    sortValue: (model) => model.id,
    render: (model) => (
      <div className="flex flex-col">
        <span className="font-mono text-[11px] text-text">{model.id}</span>
        {model.label !== model.id ? <span className="text-[10.5px] text-subtle">{model.label}</span> : null}
      </div>
    ),
  },
  {
    key: "context",
    header: "Context",
    align: "right",
    mono: true,
    sortable: true,
    sortValue: (model) => model.contextWindow ?? -1,
    render: (model) => known(model.contextWindow, "context window unknown"),
  },
  {
    key: "availability",
    header: "Availability",
    sortable: true,
    sortValue: (model) => (model.available ? 1 : 0),
    render: (model) => <Badge tone={model.available ? "ok" : "bad"}>{model.available ? "available" : "unavailable"}</Badge>,
  },
  {
    key: "requests",
    header: "Requests",
    align: "right",
    mono: true,
    sortable: true,
    sortValue: (model) => model.requests ?? -1,
    render: (model) => known(model.requests, "no request count reported"),
  },
  {
    key: "tokens",
    header: "Tokens",
    align: "right",
    mono: true,
    sortable: true,
    sortValue: (model) => model.tokens ?? -1,
    render: (model) => known(model.tokens, "no token usage reported"),
  },
  {
    key: "cost",
    header: "Cost",
    align: "right",
    mono: true,
    sortable: true,
    sortValue: (model) => model.costUsd ?? -1,
    render: (model) => known(model.costUsd, "no cost reported", (value) => `$${compact(value)}`),
  },
  {
    key: "latency",
    header: "P50 latency",
    align: "right",
    mono: true,
    sortable: true,
    sortValue: (model) => model.latencyP50Ms ?? -1,
    render: (model) => known(model.latencyP50Ms, "no latency sample", (value) => `${Math.round(value)} ms`),
  },
  {
    key: "errors",
    header: "Errors",
    align: "right",
    mono: true,
    sortable: true,
    sortValue: (model) => model.errors ?? -1,
    render: (model) => <span className={model.errors != null && model.errors > 0 ? "text-bad" : undefined}>{known(model.errors, "no error count reported")}</span>,
  },
  {
    key: "lastUsed",
    header: "Last used",
    mono: true,
    sortable: true,
    sortValue: (model) => model.lastUsedAt ?? 0,
    render: (model) => <span className="text-muted">{since(model.lastUsedAt)}</span>,
  },
];

function ModelsTab({ models }: { models: ProviderModel[] }) {
  if (models.length === 0) {
    return <EmptyState icon="layers" title="No models" description="This provider exposes no models yet." />;
  }
  return <DataTable columns={MODEL_COLUMNS} rows={models} rowKey={(model) => model.id} />;
}

const CREDENTIAL_COLUMNS = (onDelete: (credential: CredentialSummary) => void): Column<CredentialSummary>[] => [
  { key: "alias", header: "Alias", mono: true, render: (credential) => credential.alias },
  {
    key: "state",
    header: "State",
    render: (credential) => <Badge tone={credentialTone(credential.state)}>{credential.state.replace("_", " ")}</Badge>,
  },
  { key: "fingerprint", header: "Fingerprint", mono: true, render: (credential) => <span className="text-muted">{credential.fingerprint}</span> },
  { key: "createdAt", header: "Created", mono: true, render: (credential) => since(credential.createdAt) },
  { key: "lastUsedAt", header: "Last used", mono: true, render: (credential) => since(credential.lastUsedAt) },
  {
    key: "actions",
    header: "",
    align: "right",
    render: (credential) => (
      <IconButton icon="trash" label={`Delete ${credential.alias}`} onClick={() => onDelete(credential)} className="text-muted hover:text-bad" />
    ),
  },
];

function CredentialsTab({
  credentials,
  onAdd,
  onDelete,
}: {
  credentials: CredentialSummary[];
  onAdd: () => void;
  onDelete: (credential: CredentialSummary) => void;
}) {
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-3">
        <p className="text-[11.5px] text-muted">
          Only aliases, state and fingerprints are shown. Secret material never leaves the host.
        </p>
        <Button icon="plus" onClick={onAdd}>
          Add credential
        </Button>
      </div>
      {credentials.length === 0 ? (
        <EmptyState
          icon="key"
          title="No credential configured"
          description="This provider is missing a credential. Add a key before routing requests to it."
          action={
            <Button variant="primary" icon="plus" onClick={onAdd}>
              Add credential
            </Button>
          }
        />
      ) : (
        <DataTable columns={CREDENTIAL_COLUMNS(onDelete)} rows={credentials} rowKey={(credential) => credential.id} />
      )}
    </div>
  );
}

function UsageTab({ quota }: { quota: ProviderQuota | null }) {
  if (!quota) {
    return <EmptyState icon="gauge" title="No quota reported" description="This provider does not report a quota window." />;
  }
  return (
    <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
      <Card title="Requests quota" subtitle={quota.window}>
        <QuotaBar used={quota.requestsUsed} limit={quota.requestsLimit} unit="request" />
      </Card>
      <Card title="Tokens quota" subtitle={quota.window}>
        <QuotaBar used={quota.tokensUsed} limit={quota.tokensLimit} unit="token" />
      </Card>
      <Card title="Window" className="lg:col-span-2">
        <KV
          rows={[
            { label: "Window", value: quota.window, mono: true },
            { label: "Resets", value: quota.resetsAt != null ? timestamp(quota.resetsAt) : "unknown" },
          ]}
        />
      </Card>
    </div>
  );
}

function QuotaBar({ used, limit, unit }: { used: number | null; limit: number | null; unit: string }) {
  if (used == null || limit == null) {
    return <div className="text-xs text-muted">Usage unknown — the provider does not report its {unit} quota.</div>;
  }
  return <ProgressBar value={used} max={limit} tone={used / limit > 0.9 ? "warn" : "accent"} label={`${compact(used)} / ${compact(limit)}`} />;
}

function HealthTab({ entry }: { entry: ProviderHealthEntry | null }) {
  if (!entry) {
    return <EmptyState icon="activity" title="No health check yet" description="Probe this provider from the Health page to record a result." />;
  }
  return (
    <Card title="Last health check" className="max-w-xl">
      <KV
        rows={[
          { label: "Status", value: <Badge tone={healthTone(entry.health)} dot>{entry.health}</Badge> },
          { label: "Checked", value: `${timestamp(entry.checkedAt)} (${since(entry.checkedAt)})` },
          { label: "Latency", value: known(entry.latencyMs, "probe recorded no latency", (value) => `${Math.round(value)} ms`) },
          { label: "Message", value: entry.message ?? "—" },
        ]}
      />
    </Card>
  );
}

const REQUEST_COLUMNS: Column<RouterRequestSummary>[] = [
  { key: "at", header: "Time", mono: true, sortable: true, sortValue: (request) => request.at, render: (request) => since(request.at) },
  { key: "id", header: "Request", mono: true, render: (request) => request.id },
  { key: "model", header: "Model", mono: true, render: (request) => request.model },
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
    render: (request) => known(request.durationMs, "no duration recorded", (value) => `${Math.round(value)} ms`),
  },
  {
    key: "ttft",
    header: "TTFT",
    align: "right",
    mono: true,
    render: (request) => known(request.ttftMs, "no TTFT recorded", (value) => `${Math.round(value)} ms`),
  },
  {
    key: "cost",
    header: "Cost",
    align: "right",
    mono: true,
    render: (request) => known(request.costUsd, "no cost recorded", (value) => `$${compact(value)}`),
  },
];

function ProviderRequestsTab({ query }: { query: UseQueryResult<RouterRequestSummary[], Error> }) {
  return (
    <AsyncBoundary
      query={query}
      isEmpty={(requests) => requests.length === 0}
      empty={<EmptyState icon="list" title="No requests recorded" description="This provider has no request traces in the current window." />}
      skeleton={<Skeleton variant="table" />}
    >
      {(requests) => <DataTable dense columns={REQUEST_COLUMNS} rows={requests} rowKey={(request) => request.id} />}
    </AsyncBoundary>
  );
}

function AddCredentialModal({ open, providerId, onClose }: { open: boolean; providerId: string; onClose: () => void }) {
  const [alias, setAlias] = useState("");
  const [secret, setSecret] = useState("");
  const save = useDesktopCommand("router_credential_save");
  const client = useQueryClient();

  const submit = () => {
    save.mutate(
      { query: { providerId, alias: alias.trim(), secret } },
      {
        onSuccess: (summary) => {
          pushToast(`Credential "${summary.alias}" saved`, "ok");
          void client.invalidateQueries({ queryKey: ["router_provider_get"] });
          setAlias("");
          setSecret("");
          onClose();
        },
        onError: (error) => pushToast(`Save failed — ${error.message}`, "bad"),
      },
    );
  };

  const ready = alias.trim() !== "" && secret.trim() !== "";
  return (
    <Modal
      open={open}
      onClose={onClose}
      title="Add credential"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" loading={save.isPending} disabled={!ready} onClick={submit}>
            Save credential
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <Input id="credential-alias" label="Alias" placeholder="cred-or-main" value={alias} onChange={(event) => setAlias(event.target.value)} />
        <Input
          id="credential-secret"
          label="Secret"
          type="password"
          autoComplete="off"
          hint="Sent to the host once; the UI never reads it back."
          value={secret}
          onChange={(event) => setSecret(event.target.value)}
        />
      </div>
    </Modal>
  );
}
