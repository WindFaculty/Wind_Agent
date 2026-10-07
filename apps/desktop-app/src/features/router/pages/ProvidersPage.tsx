import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useNavigate } from "react-router";
import { compact } from "../../../lib/format";
import { useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { pushToast } from "../../../shared/state/uiStore";
import type { ProviderKind, ProviderSummary } from "../../../shared/types/router";
import {
  AsyncBoundary,
  Badge,
  Button,
  ContextMenu,
  EmptyState,
  Icon,
  Input,
  KV,
  Modal,
  PageHeader,
  ReadingValue,
  Select,
  Skeleton,
  StatusDot,
} from "../../../shared/ui";
import { PROVIDER_KIND_ICON, PROVIDER_KIND_OPTIONS, healthTone, readNum, since, usd } from "../format";

/** Provider-first list (`wind_agent_v1.md` section 14, Providers). */
export function ProvidersPage() {
  const query = useDesktopQuery("router_providers_list", undefined);
  const [addOpen, setAddOpen] = useState(false);
  const [removeTarget, setRemoveTarget] = useState<ProviderSummary | null>(null);
  const navigate = useNavigate();
  const client = useQueryClient();

  const selectProvider = useDesktopCommand("router_provider_select");
  const probeProvider = useDesktopCommand("router_provider_probe");
  const removeProvider = useDesktopCommand("router_provider_remove");

  const invalidate = () => {
    void client.invalidateQueries({ queryKey: ["router_providers_list"] });
    void client.invalidateQueries({ queryKey: ["router_health_get"] });
  };

  const handleSelect = (provider: ProviderSummary) => {
    selectProvider.mutate(
      { query: { providerId: provider.id } },
      {
        onSuccess: () => {
          pushToast(`"${provider.label}" set active`, "ok");
          invalidate();
        },
        onError: (error) => pushToast(`Cannot set "${provider.label}" active — ${error.message}`, "bad"),
      },
    );
  };

  const handleProbe = (provider: ProviderSummary) => {
    probeProvider.mutate(
      { query: { providerId: provider.id } },
      {
        onSuccess: (entry) => {
          pushToast(
            `${provider.label}: ${entry.health}${entry.latencyMs != null ? ` · ${Math.round(entry.latencyMs)} ms` : ""}`,
            entry.health === "healthy" ? "ok" : "warn",
          );
          invalidate();
        },
        onError: (error) => pushToast(`${provider.label}: probe failed — ${error.message}`, "bad"),
      },
    );
  };

  const handleRemove = () => {
    if (!removeTarget) return;
    removeProvider.mutate(
      { query: { providerId: removeTarget.id } },
      {
        onSuccess: () => {
          pushToast(`"${removeTarget.label}" removed`, "neutral");
          setRemoveTarget(null);
          invalidate();
        },
        onError: (error) => pushToast(`Remove failed — ${error.message}`, "bad"),
      },
    );
  };

  return (
    <>
      <PageHeader
        title="Providers"
        description="Upstream providers with their models, credentials and health."
        actions={
          <Button variant="primary" icon="plus" onClick={() => setAddOpen(true)}>
            Add provider
          </Button>
        }
      />
      <AsyncBoundary
        query={query}
        isEmpty={(providers) => providers.length === 0}
        empty={
          <EmptyState
            icon="server"
            title="No providers configured"
            description="Add a provider to start routing model traffic."
            action={
              <Button variant="primary" icon="plus" onClick={() => setAddOpen(true)}>
                Add provider
              </Button>
            }
          />
        }
        skeleton={<Skeleton variant="card" count={3} />}
      >
        {(providers) => (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">
            {providers.map((provider) => (
              <ContextMenu
                key={provider.id}
                items={[
                  { label: "Set active", icon: "check", onSelect: () => handleSelect(provider) },
                  { label: "Probe", icon: "activity", onSelect: () => handleProbe(provider) },
                  { label: "Remove", icon: "trash", danger: true, onSelect: () => setRemoveTarget(provider) },
                ]}
              >
                <button
                  type="button"
                  onClick={(event) => {
                    if ((event.target as HTMLElement).closest('[role="menu"]')) return;
                    navigate(`/router/providers/${provider.id}`);
                  }}
                  className="flex w-full flex-col gap-2 rounded-lg border border-line bg-surface-1 p-3.5 text-left transition-colors hover:border-line-strong hover:bg-surface-2"
                >
                  <div className="flex items-center gap-2">
                    <Icon name={PROVIDER_KIND_ICON[provider.kind]} size={15} className="text-muted" />
                    <span className="min-w-0 flex-1 truncate text-[13px] font-semibold text-heading">{provider.label}</span>
                    <StatusDot tone={healthTone(provider.health)} title={provider.health} />
                    <Badge tone={healthTone(provider.health)}>{provider.health}</Badge>
                  </div>
                  <KV
                    rows={[
                      { label: "Kind", value: provider.kind, mono: true },
                      { label: "Models", value: String(provider.modelCount) },
                      { label: "Requests 24h", value: compact(provider.requests24h) },
                      {
                        label: "Cost 24h",
                        value: <ReadingValue value={readNum(provider.cost24hUsd, "this provider did not report cost")} render={usd} />,
                      },
                      { label: "Last used", value: since(provider.lastUsedAt) },
                    ]}
                  />
                  <div className="flex items-center gap-1 text-[11px] text-subtle">
                    Open provider
                    <Icon name="chevron-right" size={12} />
                  </div>
                </button>
              </ContextMenu>
            ))}
          </div>
        )}
      </AsyncBoundary>

      <AddProviderModal open={addOpen} onClose={() => setAddOpen(false)} />
      <Modal
        open={removeTarget != null}
        onClose={() => setRemoveTarget(null)}
        title="Remove provider"
        footer={
          <>
            <Button onClick={() => setRemoveTarget(null)}>Cancel</Button>
            <Button variant="danger" loading={removeProvider.isPending} onClick={handleRemove}>
              Remove
            </Button>
          </>
        }
      >
        <p className="text-[13px] leading-relaxed text-text">
          Remove <span className="font-mono text-heading">{removeTarget?.label}</span>? Its credentials, models and request
          history disappear from the router.
        </p>
      </Modal>
    </>
  );
}

function AddProviderModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [label, setLabel] = useState("");
  const [kind, setKind] = useState<ProviderKind>("openrouter");
  const [endpoint, setEndpoint] = useState("");
  const save = useDesktopCommand("router_provider_save");
  const client = useQueryClient();

  const submit = () => {
    const providerId =
      label
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-+|-+$/g, "") || `provider-${Date.now()}`;
    save.mutate(
      { query: { providerId, label: label.trim(), kind, endpoint: endpoint.trim(), enabled: true } },
      {
        onSuccess: (detail) => {
          pushToast(`${detail.provider.label} saved`, "ok");
          void client.invalidateQueries({ queryKey: ["router_providers_list"] });
          setLabel("");
          setEndpoint("");
          setKind("openrouter");
          onClose();
        },
        onError: (error) => pushToast(`Save failed — ${error.message}`, "bad"),
      },
    );
  };

  const ready = label.trim() !== "" && endpoint.trim() !== "";
  return (
    <Modal
      open={open}
      onClose={onClose}
      title="Add provider"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" loading={save.isPending} disabled={!ready} onClick={submit}>
            Save provider
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <Input id="provider-label" label="Label" placeholder="Acme Cloud" value={label} onChange={(event) => setLabel(event.target.value)} />
        <Select
          id="provider-kind"
          label="Kind"
          options={PROVIDER_KIND_OPTIONS}
          value={kind}
          onChange={(event) => setKind(event.target.value as ProviderKind)}
        />
        <Input
          id="provider-endpoint"
          label="Endpoint"
          placeholder="https://api.example.com/v1"
          value={endpoint}
          onChange={(event) => setEndpoint(event.target.value)}
        />
      </div>
    </Modal>
  );
}
