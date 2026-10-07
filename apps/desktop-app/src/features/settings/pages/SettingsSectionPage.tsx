import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useParams } from "react-router";
import { compact } from "../../../lib/format";
import { PageContainer } from "../../../layouts/WorkspaceLayout";
import { desktopQueryKey, useDesktopCommand, useDesktopQuery } from "../../../shared/ipc/client";
import { pushToast, setSidebarCollapsed, setTheme, useUiState } from "../../../shared/state/uiStore";
import {
  AsyncBoundary,
  Badge,
  Button,
  Card,
  CodeBlock,
  DataTable,
  EmptyState,
  Icon,
  Input,
  KV,
  Modal,
  PageHeader,
  ProgressBar,
  Select,
  Switch,
  Tooltip,
  type Column,
} from "../../../shared/ui";
import type {
  SettingDescriptor,
  SettingsCatalog,
  SettingsSection,
  StorageRoot,
} from "../../../shared/types/settings";
import { isSettingsSectionId } from "../sections";

/**
 * One settings section. Every descriptor renders the audit metadata
 * (`wind_agent_v1.md` section 36: scope, source, restart/hot-reload, owner,
 * not-consumed reason) so "UI says saved, runtime never sees it" stays visible
 * instead of hidden.
 */
export function SettingsSectionPage() {
  const { section } = useParams();
  const valid = isSettingsSectionId(section);
  const catalog = useDesktopQuery("settings_catalog_get", undefined, { enabled: valid });

  if (!valid) {
    return (
      <PageContainer>
        <EmptyState
          icon="settings"
          title="Unknown settings section"
          description={`"${section ?? ""}" is not one of the eleven Settings sections.`}
          action={
            <Link to="/settings/general" className="text-[12px] font-medium text-accent hover:underline">
              Back to Settings
            </Link>
          }
        />
      </PageContainer>
    );
  }

  return (
    <PageContainer>
      <AsyncBoundary
        query={catalog}
        isEmpty={(data) => data.sections.length === 0}
        empty={<EmptyState icon="settings" title="Settings catalog is empty" description="The host returned no settings sections." />}
        skeleton={<div className="h-64 animate-pulse rounded-lg bg-surface-3" />}
      >
        {(data) => {
          const found = data.sections.find((candidate) => candidate.id === section);
          if (!found) {
            return (
              <EmptyState
                icon="settings"
                title="Section unavailable"
                description={`The settings catalog has no data for "${section}".`}
                action={
                  <Link to="/settings/general" className="text-[12px] font-medium text-accent hover:underline">
                    Back to Settings
                  </Link>
                }
              />
            );
          }
          return <SectionBody section={found} />;
        }}
      </AsyncBoundary>
    </PageContainer>
  );
}

/**
 * Theme and sidebar are global UI state (`shared/state/uiStore.ts`), not app
 * config: the Appearance section wires them to the live store and skips the
 * duplicate catalog rows so there is exactly one source of truth.
 */
const GLOBAL_UI_KEYS = new Set(["appearance.theme", "appearance.sidebarCollapsed"]);

function SectionBody({ section }: { section: SettingsSection }) {
  const [confirmOpen, setConfirmOpen] = useState(false);
  const queryClient = useQueryClient();
  const setValue = useDesktopCommand("settings_value_set");
  const reset = useDesktopCommand("settings_reset_section");
  const pendingKey = setValue.isPending ? (setValue.variables?.query.key ?? null) : null;

  const applyCatalog = (data: SettingsCatalog) => {
    queryClient.setQueryData(desktopQueryKey("settings_catalog_get", undefined), data);
  };

  const commit = (key: string, value: unknown) => {
    setValue.mutate(
      { query: { key, value } },
      {
        onSuccess: applyCatalog,
        onError: (error) => pushToast(`Could not save ${key}: ${error.message}`, "bad"),
      },
    );
  };

  const confirmReset = () => {
    reset.mutate(
      { query: { section: section.id } },
      {
        onSuccess: (data) => {
          applyCatalog(data);
          pushToast(`${section.label} reset to defaults`, "ok");
        },
        onError: (error) => pushToast(`Could not reset ${section.label}: ${error.message}`, "bad"),
        onSettled: () => setConfirmOpen(false),
      },
    );
  };

  const visible =
    section.id === "appearance"
      ? section.settings.filter((setting) => !GLOBAL_UI_KEYS.has(setting.key))
      : section.settings;

  return (
    <>
      <PageHeader
        title={section.label}
        description={section.description}
        actions={
          <div className="flex items-center gap-2">
            {section.id === "diagnostics" ? (
              <Tooltip content="arrives with desktop/07-settings backend">
                <Button icon="download" disabled>
                  Export diagnostic bundle
                </Button>
              </Tooltip>
            ) : null}
            <Button icon="refresh" disabled={reset.isPending} onClick={() => setConfirmOpen(true)}>
              Reset section
            </Button>
          </div>
        }
      />
      {section.id === "appearance" ? <AppearanceGlobalCard /> : null}
      <Card bodyClassName="py-0">
        {visible.length === 0 ? (
          <EmptyState className="my-3" title="No settings in this section" />
        ) : (
          visible.map((setting) => (
            <SettingRow
              key={setting.key}
              setting={setting}
              sectionId={section.id}
              disabled={pendingKey === setting.key}
              onCommit={(value) => commit(setting.key, value)}
            />
          ))
        )}
      </Card>
      {section.id === "storage" ? <StorageCard /> : null}
      {section.id === "updates" ? <UpdatesCard /> : null}
      {section.id === "about" ? <AboutCard /> : null}
      <Modal
        open={confirmOpen}
        onClose={() => setConfirmOpen(false)}
        title={`Reset ${section.label}?`}
        footer={
          <>
            <Button onClick={() => setConfirmOpen(false)}>Cancel</Button>
            <Button variant="danger" loading={reset.isPending} onClick={confirmReset}>
              Reset
            </Button>
          </>
        }
      >
        <p className="text-xs leading-relaxed text-muted">
          Every setting in {section.label} goes back to its default value. Values that need a restart keep the running
          value until the host restarts.
        </p>
      </Modal>
    </>
  );
}

function SettingRow({
  setting,
  sectionId,
  disabled,
  onCommit,
}: {
  setting: SettingDescriptor;
  sectionId: string;
  disabled: boolean;
  onCommit: (value: unknown) => void;
}) {
  // runtime-state and OS-credential values are read-only by definition: the
  // app config cannot write what the host owns.
  const readOnly =
    setting.source === "runtime-state" || setting.source === "os-credential" || setting.valueType === "secret-ref";
  return (
    <div className="flex items-start gap-4 border-b border-line/60 px-3.5 py-3 last:border-b-0" data-setting={setting.key}>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[13px] font-medium text-heading">{setting.label}</span>
          {sectionId === "integrations" && setting.notConsumedReason ? <Badge tone="bad">UNAVAILABLE</Badge> : null}
          {setting.requiresRestart ? <Badge tone="warn">restart required</Badge> : null}
          {setting.hotReload ? <Badge tone="info">hot reload</Badge> : null}
          {setting.notConsumedReason ? <Badge tone="warn">not consumed</Badge> : null}
          {readOnly ? <Badge tone="neutral">read only</Badge> : null}
        </div>
        <p className="mt-0.5 text-[11px] leading-snug text-muted">{setting.description}</p>
        <div className="mt-1 font-mono text-[10px] text-subtle">
          scope: {setting.scope} · source: {setting.source} · owner: {setting.owner}
        </div>
        {setting.notConsumedReason ? (
          <div className="mt-1 flex items-start gap-1.5 text-[11px] leading-snug text-warn">
            <Icon name="alert" size={12} className="mt-0.5 shrink-0" />
            <span>{setting.notConsumedReason}</span>
          </div>
        ) : null}
      </div>
      <div className="shrink-0 pt-0.5">
        <SettingControl setting={setting} disabled={disabled || readOnly} onCommit={onCommit} />
      </div>
    </div>
  );
}

function SettingControl({
  setting,
  disabled,
  onCommit,
}: {
  setting: SettingDescriptor;
  disabled: boolean;
  onCommit: (value: unknown) => void;
}) {
  switch (setting.valueType) {
    case "boolean":
      return (
        <Switch
          checked={setting.value === true}
          disabled={disabled}
          label={setting.label}
          onChange={(checked) => onCommit(checked)}
        />
      );
    case "select":
      return (
        <Select
          className="w-56"
          aria-label={setting.label}
          value={String(setting.value ?? "")}
          disabled={disabled}
          options={setting.options ?? []}
          onChange={(event) => onCommit(event.target.value)}
        />
      );
    case "number":
      return <DraftInput setting={setting} disabled={disabled} type="number" onCommit={onCommit} />;
    case "path":
      return (
        <div className="flex items-center gap-1.5">
          <DraftInput setting={setting} disabled={disabled} type="text" onCommit={onCommit} />
          <Tooltip content="comes with the host">
            <Button size="sm" icon="folder" disabled>
              Browse…
            </Button>
          </Tooltip>
        </div>
      );
    case "secret-ref":
      return <SecretValue />;
    case "string":
    default:
      if (setting.source === "runtime-state" || setting.source === "os-credential") {
        return <ReadOnlyValue value={setting.value} />;
      }
      return <DraftInput setting={setting} disabled={disabled} type="text" onCommit={onCommit} />;
  }
}

/** Text/number/path inputs commit on blur or Enter, not per keystroke. */
function DraftInput({
  setting,
  disabled,
  type,
  onCommit,
}: {
  setting: SettingDescriptor;
  disabled: boolean;
  type: "text" | "number";
  onCommit: (value: unknown) => void;
}) {
  const [draft, setDraft] = useState(() => String(setting.value ?? ""));
  useEffect(() => {
    setDraft(String(setting.value ?? ""));
  }, [setting.value]);

  const submit = () => {
    if (type === "number") {
      const parsed = Number(draft);
      if (draft.trim() === "" || !Number.isFinite(parsed)) {
        setDraft(String(setting.value ?? ""));
        return;
      }
      if (parsed !== setting.value) onCommit(parsed);
      return;
    }
    if (draft !== setting.value) onCommit(draft);
  };

  return (
    <Input
      type={type}
      className="w-56"
      aria-label={setting.label}
      value={draft}
      disabled={disabled}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={submit}
      onKeyDown={(event) => {
        if (event.key === "Enter") submit();
      }}
    />
  );
}

/** Secret values are never rendered — only their presence and source. */
function SecretValue() {
  return (
    <div
      className="flex h-8 w-56 items-center gap-2 rounded-md border border-line bg-bg-subtle px-2.5"
      title="Secret values are never rendered"
    >
      <Icon name="key" size={13} className="shrink-0 text-subtle" />
      <span className="font-mono text-[12px] tracking-widest text-muted">••••••••</span>
      <span className="ml-auto font-mono text-[10px] uppercase tracking-wider text-subtle">keychain</span>
    </div>
  );
}

function ReadOnlyValue({ value }: { value: unknown }) {
  return <span className="font-mono text-[12px] text-muted">{value == null ? "unknown" : String(value)}</span>;
}

function AppearanceGlobalCard() {
  const ui = useUiState();
  return (
    <Card title="Desktop shell" subtitle="Global UI state — applied immediately, stored on this machine">
      <div className="flex flex-col">
        <div className="flex items-center gap-3 border-b border-line/60 py-2 first:pt-0">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-medium text-heading">Dark theme</div>
            <div className="text-[11px] text-muted">Switches the shell between dark and light.</div>
          </div>
          <Switch checked={ui.theme === "dark"} label="Dark theme" onChange={(checked) => setTheme(checked ? "dark" : "light")} />
        </div>
        <div className="flex items-center gap-3 py-2 last:pb-0">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-medium text-heading">Collapse sidebar</div>
            <div className="text-[11px] text-muted">Frees horizontal space for workspace pages.</div>
          </div>
          <Switch checked={ui.sidebarCollapsed} label="Collapse sidebar" onChange={setSidebarCollapsed} />
        </div>
      </div>
    </Card>
  );
}

function stamp(ms: number): string {
  return new Date(ms).toLocaleString();
}

const ROOT_COLUMNS: Column<StorageRoot>[] = [
  { key: "label", header: "Root", render: (row) => row.label },
  { key: "path", header: "Path", render: (row) => <span className="font-mono text-[11px]">{row.path}</span> },
  { key: "bytes", header: "Bytes", align: "right", render: (row) => compact(row.bytes) },
  { key: "files", header: "Files", align: "right", render: (row) => (row.files != null ? String(row.files) : "unknown") },
];

function StorageCard() {
  const query = useDesktopQuery("settings_storage_get", undefined);
  return (
    <Card title="Measured storage" subtitle="Where the bytes actually live on this machine">
      <AsyncBoundary query={query} skeleton={<div className="h-24 animate-pulse rounded bg-surface-3" />}>
        {(report) => {
          const total = report.diskTotalBytes;
          const free = report.diskFreeBytes;
          const used = total != null && free != null ? total - free : null;
          return (
            <div className="flex flex-col gap-3">
              {used != null && total != null ? (
                <div className="flex flex-col gap-1">
                  <ProgressBar value={used} max={total} label={`${Math.round((used / total) * 100)}% used`} />
                  <div className="text-[11px] text-muted">
                    {compact(used)} used · {compact(free)} free of {compact(total)}
                  </div>
                </div>
              ) : (
                <div className="text-[11px] text-muted">Disk usage unknown — the host did not report capacity.</div>
              )}
              <DataTable columns={ROOT_COLUMNS} rows={report.roots} rowKey={(row) => row.key} dense />
              <div className="text-right font-mono text-[10px] text-subtle">measured {stamp(report.measuredAt)}</div>
            </div>
          );
        }}
      </AsyncBoundary>
    </Card>
  );
}

function UpdatesCard() {
  const query = useDesktopQuery("settings_updates_get", undefined);
  return (
    <Card
      title="Update channel"
      subtitle="Foundation state: the host has no update feed yet"
      actions={
        <Tooltip content="Update checks arrive with the packaged host (Foundation)">
          <Button size="sm" icon="refresh" disabled>
            Check now
          </Button>
        </Tooltip>
      }
    >
      <AsyncBoundary query={query} skeleton={<div className="h-24 animate-pulse rounded bg-surface-3" />}>
        {(status) => {
          const tone =
            status.state === "up_to_date"
              ? "ok"
              : status.state === "available"
                ? "info"
                : status.state === "error"
                  ? "bad"
                  : "warn";
          return (
            <div className="flex flex-col gap-2">
              <KV
                rows={[
                  { label: "Current", value: status.currentVersion, mono: true },
                  { label: "Latest", value: status.latestVersion ?? "unknown", mono: true },
                  { label: "Channel", value: status.channel, mono: true },
                  { label: "State", value: <Badge tone={tone}>{status.state}</Badge> },
                  { label: "Last checked", value: status.lastCheckedAt != null ? stamp(status.lastCheckedAt) : "never" },
                ]}
              />
              {status.message ? (
                <div className="rounded-md border border-warn/40 bg-warn-soft px-3 py-2 text-[11.5px] leading-relaxed text-text">
                  {status.message}
                </div>
              ) : null}
            </div>
          );
        }}
      </AsyncBoundary>
    </Card>
  );
}

function AboutCard() {
  const query = useDesktopQuery("settings_about_get", undefined);
  return (
    <Card title="Build" subtitle="What this installation is running">
      <AsyncBoundary query={query} skeleton={<div className="h-24 animate-pulse rounded bg-surface-3" />}>
        {(info) => (
          <div className="flex flex-col gap-3">
            <KV
              rows={[
                { label: "App", value: info.appVersion, mono: true },
                { label: "Host", value: info.hostVersion ?? "not installed", mono: true },
                { label: "Router", value: info.routerVersion ?? "not installed", mono: true },
                { label: "Local runtime", value: info.localRuntimeVersion ?? "not installed", mono: true },
                { label: "Database", value: info.databaseVersion ?? "unknown", mono: true },
                { label: "License", value: info.license },
              ]}
            />
            <CodeBlock label="Build digest" code={info.buildDigest} />
            <div className="flex flex-wrap gap-3">
              {info.links.map((link) => (
                <a
                  key={link.url}
                  href={link.url}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1 text-[12px] font-medium text-accent hover:underline"
                >
                  {link.label}
                  <Icon name="external" size={12} />
                </a>
              ))}
            </div>
          </div>
        )}
      </AsyncBoundary>
    </Card>
  );
}
