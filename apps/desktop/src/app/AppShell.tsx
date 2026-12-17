import { useCallback, useEffect, useRef, useState } from "react";
import { Group, Panel, Separator, usePanelRef } from "react-resizable-panels";
import { vi } from "../i18n/vi";
import { PermissionToast } from "../features/permissions/PermissionToast";
import { StatusBar } from "../features/workspace/StatusBar";
import { activeHost, createSession } from "../state/runtime";
import { useReviewStore } from "../state/reviewStore";
import { useSettingsStore } from "../state/settingsStore";
import {
  INFO_MAX,
  INFO_MIN,
  SIDE_MAX,
  SIDE_MIN,
  serializeUiLayout,
  useUiStore,
  type ActivityView,
} from "../state/uiStore";
import { useWorkspaceStore } from "../state/workspaceStore";
import { ActivityBar } from "./ActivityBar";
import { CentreGroups } from "./CentreGroups";
import { InfoPane } from "./InfoPane";
import { ShellHeader } from "./ShellHeader";
import { SideView } from "./SideView";
import { focusExplorer, shortcutAction } from "./shortcuts";
import { closeCentreGroup, closeCentreTab, restoreWorkspaceTabs } from "./tabsActions";

const SIDE_VIEWS: ActivityView[] = ["explorer", "sessions", "review", "browser", "manager", "vm"];

function saveLayout(json: string): void {
  let host: ReturnType<typeof activeHost>;
  try {
    host = activeHost();
  } catch {
    // Host is not ready yet; the next layout change retries.
    return;
  }
  void useSettingsStore.getState().updateFresh(host, (settings) => ({ ...settings, ui_layout: json })).catch(() => {});
}

export function AppShell() {
  const workspaceId = useWorkspaceStore(
    (state) => state.activeWorkspaceId ?? state.order[0],
  );
  const exists = useWorkspaceStore((state) =>
    workspaceId ? state.workspaces[workspaceId] !== undefined : false,
  );
  const activeSession = useWorkspaceStore((state) =>
    workspaceId ? state.activeSessionByWorkspace[workspaceId] : undefined,
  );
  const hydrated = useUiStore((state) => state.hydrated);
  const activity = useUiStore((state) => state.activity);
  const sideVisible = useUiStore((state) => state.sideVisible);
  const sideSize = useUiStore((state) => state.sideSize);
  const infoVisible = useUiStore((state) => state.infoVisible);
  const infoSize = useUiStore((state) => state.infoSize);
  const autoSize = useUiStore((state) => state.autoSize);
  const foregroundPane = useUiStore((state) => state.foregroundPane);
  const [narrow, setNarrow] = useState(() => window.matchMedia("(max-width: 879px)").matches);
  const savedRef = useRef<string | null>(null);
  const sidePanelRef = usePanelRef();
  const infoPanelRef = usePanelRef();

  useEffect(() => {
    if (!workspaceId) return;
    try {
      void useReviewStore.getState().refresh(activeHost(), workspaceId).catch(() => {});
    } catch {
      // Host not ready yet; runtime will refresh after the turn event.
    }
  }, [workspaceId]);

  useEffect(() => {
    const query = window.matchMedia("(max-width: 879px)");
    const update = () => setNarrow(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);

  useEffect(() => {
    if (!workspaceId || !hydrated) return;
    const ui = useUiStore.getState();
    const managerWithoutWorkspace = !ui.activeWorkspaceId && ui.activity === "manager" && ui.sideVisible;
    ui.switchWorkspace(workspaceId);
    if (managerWithoutWorkspace) ui.showActivity("manager");
  }, [workspaceId, hydrated]);

  useEffect(() => {
    if (!hydrated || !workspaceId) return;
    void restoreWorkspaceTabs(workspaceId);
  }, [hydrated, workspaceId]);

  // Below the combined panel minima, share the available space between the
  // two tool panes without overwriting the user's wide-window layout.
  const sideOpen = sideVisible && SIDE_VIEWS.includes(activity);
  const showInfo = infoVisible && (!narrow || !sideOpen || foregroundPane === "info");
  const showSide = sideOpen && (!narrow || !showInfo);
  const toggleSide = useCallback(() => {
    const ui = useUiStore.getState();
    if (showSide) ui.setSideVisible(false);
    else ui.showActivity(SIDE_VIEWS.includes(activity) ? activity : "explorer");
  }, [showSide, activity]);
  const toggleInfo = useCallback(() => {
    useUiStore.getState().setInfoVisible(!showInfo);
  }, [showInfo]);

  useEffect(() => {
    if (!hydrated) return;
    savedRef.current = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unsubscribe = useUiStore.subscribe((state) => {
      if (!state.hydrated) return;
      const json = serializeUiLayout(state);
      if (json === savedRef.current) return;
      savedRef.current = json;
      if (timer !== undefined) clearTimeout(timer);
      timer = setTimeout(() => saveLayout(json), 500);
    });
    return () => {
      unsubscribe();
      if (timer !== undefined) clearTimeout(timer);
      const json = serializeUiLayout(useUiStore.getState());
      if (json !== savedRef.current) saveLayout(json);
    };
  }, [hydrated]);

  useEffect(() => {
    if (!workspaceId) return;
    const onKeyDown = (event: KeyboardEvent): void => {
      const action = shortcutAction(event);
      if (!action) return;
      event.preventDefault();
      const ui = useUiStore.getState();
      switch (action) {
        case "toggle-side":
          toggleSide();
          break;
        case "toggle-info":
          toggleInfo();
          break;
        case "find-file":
          focusExplorer("filter");
          break;
        case "show-explorer":
          ui.showActivity("explorer");
          break;
        case "show-sessions":
          ui.showActivity("sessions");
          break;
        case "show-review":
          ui.showActivity("review");
          break;
        case "focus-composer": {
          const composer = document.querySelector<HTMLTextAreaElement>(
            '[data-testid="centre-tab-panel"]:not([hidden]) .composer-input',
          );
          composer?.focus();
          break;
        }
        case "new-session":
          void createSession(workspaceId).catch(() => {});
          break;
        case "split-right":
          ui.splitRight();
          break;
        case "close-tab": {
          const group = ui.groups[ui.focusedGroup];
          if (group?.activeTabId) closeCentreTab(workspaceId, ui.focusedGroup, group.activeTabId);
          else if (ui.groups.length > 1) closeCentreGroup(workspaceId, ui.focusedGroup);
          break;
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [workspaceId, toggleSide, toggleInfo]);

  if (!workspaceId || !exists) {
    return <p className="empty-state">{vi.common.loading}</p>;
  }

  return (
    <div
      className="app-shell"
      data-testid="app-shell"
      data-active-session={activeSession ?? ""}
    >
      <ShellHeader workspaceId={workspaceId} showSide={showSide} showInfo={showInfo}
        onToggleSide={toggleSide} onToggleInfo={toggleInfo} />
      <div className="shell-main" data-testid="workspace-view">
        <ActivityBar workspaceId={workspaceId} visible={showSide} />
        <Group
          orientation="horizontal"
          className="shell-panels"
          onLayoutChanged={(_layout, meta) => {
            if (!meta.isUserInteraction) return;
            const side = sidePanelRef.current?.getSize().inPixels;
            if (side !== undefined) useUiStore.getState().setSideSize(side);
            const info = infoPanelRef.current?.getSize().inPixels;
            if (info !== undefined) useUiStore.getState().setInfoSize(info);
          }}
        >
          {showSide ? (
            <Panel
              id="side"
              className="side-panel"
              defaultSize={autoSize ? "21%" : sideSize}
              minSize={SIDE_MIN}
              maxSize={SIDE_MAX}
              groupResizeBehavior={autoSize ? "preserve-relative-size" : "preserve-pixel-size"}
              panelRef={sidePanelRef}
            >
              <SideView workspaceId={workspaceId} />
            </Panel>
          ) : null}
          {showSide ? <Separator className="resize-handle" /> : null}
          <Panel
            id="centre"
            className="centre-panel-host"
            groupResizeBehavior="preserve-relative-size"
            minSize={narrow ? 296 : 320}
          >
            <CentreGroups workspaceId={workspaceId} />
          </Panel>
          {showInfo ? <Separator className="resize-handle" /> : null}
          {showInfo ? (
            <Panel
              id="info"
              className="info-panel-host"
              defaultSize={autoSize ? "26%" : infoSize}
              minSize={INFO_MIN}
              maxSize={INFO_MAX}
              groupResizeBehavior={autoSize ? "preserve-relative-size" : "preserve-pixel-size"}
              panelRef={infoPanelRef}
            >
              <InfoPane workspaceId={workspaceId} />
            </Panel>
          ) : null}
        </Group>
      </div>
      <StatusBar workspaceId={workspaceId} />
      <PermissionToast workspaceId={workspaceId} />
    </div>
  );
}
