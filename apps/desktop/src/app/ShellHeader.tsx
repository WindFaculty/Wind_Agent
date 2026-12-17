import { Bell, PanelLeft, PanelRight, Settings } from "lucide-react";
import type { ModelCatalogEntry } from "../generated/protocol";
import { vi } from "../i18n/vi";
import { useCatalogStore, useEnabledModels } from "../state/catalogStore";
import { useHostStore } from "../state/hostStore";
import { useManagerStore } from "../state/managerStore";
import { useUiStore } from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { focusExplorer } from "./shortcuts";
import { WindMark } from "./Welcome";

export function catalogStatus(models: ModelCatalogEntry[], loaded: boolean, mock: boolean) {
  if (mock) return "mock";
  if (!loaded) return "loading";
  const configured = models.filter((model) => model.has_key || model.local);
  if (!configured.length) return "setup";
  if (configured.some((model) => model.health?.state === "healthy")) return "ready";
  if (configured.every((model) => model.health?.state === "open")) return "paused";
  return "configured";
}

export function ShellHeader({ workspaceId, showSide, showInfo, onToggleSide, onToggleInfo }: {
  workspaceId: string;
  showSide: boolean;
  showInfo: boolean;
  onToggleSide: () => void;
  onToggleInfo: () => void;
}) {
  const name = useWorkspaceStore((state) => state.workspaces[workspaceId]?.name ?? "");
  const pending = useManagerStore((state) => state.pendingCount);
  const mock = useHostStore((state) => state.mode === "mock");
  const loaded = useCatalogStore((state) => state.loaded);
  const status = catalogStatus(useEnabledModels(), loaded, mock);
  const approvals = pending ? `${vi.manager.approvals} · ${vi.manager.badge(pending)}` : vi.manager.approvals;
  return (
    <header className="shell-header">
      <div className="shell-brand">
        <WindMark size={28} className="shell-brand-mark" />
        {vi.app.title}
      </div>
      <button type="button" className="catalog-status" data-state={status}
        title={vi.shell.activity.models} onClick={() => useUiStore.getState().openModelsTab()}>
        {vi.shell.ai[status]}
      </button>
      <div className="panel-toggles">
        <button type="button" className="icon-button" aria-label={vi.shell.sideToggle}
          title={vi.shell.sideToggle} aria-pressed={showSide} onClick={onToggleSide}>
          <PanelLeft size={17} aria-hidden="true" />
        </button>
        <button type="button" className="icon-button" aria-label={vi.shell.infoToggle}
          title={vi.shell.infoToggle} aria-pressed={showInfo} onClick={onToggleInfo}>
          <PanelRight size={17} aria-hidden="true" />
        </button>
      </div>
      <button type="button" className="icon-button" aria-label={vi.shell.activity.settings}
        title={vi.shell.activity.settings} onClick={() => useUiStore.getState().openSettingsTab()}>
        <Settings size={19} aria-hidden="true" />
      </button>
      <button type="button" className="icon-button" aria-label={approvals} title={approvals}
        onClick={() => {
          useManagerStore.getState().navigate("approvals");
          useUiStore.getState().showActivity("manager");
        }}>
        <Bell size={18} aria-hidden="true" />
        {pending > 0 ? <span className="activity-badge" aria-hidden="true">{pending}</span> : null}
      </button>
      <button type="button" className="workspace-initial" title={name}
        aria-label={`${vi.shell.workspaceSwitcher} · ${name}`}
        onClick={() => focusExplorer("workspace")}>
        {name.slice(0, 1).toLocaleUpperCase("vi-VN")}
      </button>
    </header>
  );
}
