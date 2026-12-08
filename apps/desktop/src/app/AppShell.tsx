import { useEffect, useRef } from "react";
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
import { SideView } from "./SideView";
import { shortcutAction } from "./shortcuts";
import { closeCentreTab, restoreWorkspaceTabs } from "./tabsActions";

const SIDE_VIEWS: ActivityView[] = ["explorer", "sessions", "review", "browser"];

function saveLayout(json: string): void {
  let host: ReturnType<typeof activeHost>;
  try {
    host = activeHost();
  } catch {
    // Host is not ready yet; the next layout change retries.
    return;
  }
  // settings/update replaces every field, so merge the layout into the host's
  // current settings: a cached copy would revert changes saved elsewhere since
  // startup (for example another panel's save still in flight).
  void (async () => {
    try {
      await useSettingsStore.getState().load(host, true);
    } catch {
      // Keep the cached copy; load() records the error itself.
    }
    const settings = useSettingsStore.getState().settings;
    await useSettingsStore.getState().save(host, { ...settings, ui_layout: json });
  })();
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
  const settingsLoaded = useSettingsStore((state) => state.loaded);
  const hydrated = useUiStore((state) => state.hydrated);
  const activity = useUiStore((state) => state.activity);
  const sideVisible = useUiStore((state) => state.sideVisible);
  const sideSize = useUiStore((state) => state.sideSize);
  const infoVisible = useUiStore((state) => state.infoVisible);
  const infoSize = useUiStore((state) => state.infoSize);
  const theme = useUiStore((state) => state.theme);
  const density = useUiStore((state) => state.density);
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
    if (!settingsLoaded || useUiStore.getState().hydrated) return;
    useUiStore.getState().hydrate(useSettingsStore.getState().settings.ui_layout);
  }, [settingsLoaded]);

  useEffect(() => {
    if (!workspaceId || !hydrated) return;
    useUiStore.getState().switchWorkspace(workspaceId);
  }, [workspaceId, hydrated]);

  useEffect(() => {
    if (!hydrated || !workspaceId) return;
    void restoreWorkspaceTabs(workspaceId);
  }, [hydrated, workspaceId]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.dataset.density = density;
  }, [theme, density]);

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
          ui.toggleSide();
          break;
        case "toggle-info":
          ui.toggleInfo();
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
          break;
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [workspaceId]);

  if (!workspaceId || !exists) {
    return <p className="empty-state">{vi.common.loading}</p>;
  }

  const showSide = sideVisible && SIDE_VIEWS.includes(activity);

  return (
    <div
      className="app-shell"
      data-testid="app-shell"
      data-active-session={activeSession ?? ""}
    >
      <div className="shell-main" data-testid="workspace-view">
        <ActivityBar workspaceId={workspaceId} />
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
              defaultSize={sideSize}
              minSize={SIDE_MIN}
              maxSize={SIDE_MAX}
              groupResizeBehavior="preserve-pixel-size"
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
            minSize={320}
          >
            <CentreGroups workspaceId={workspaceId} />
          </Panel>
          {infoVisible ? <Separator className="resize-handle" /> : null}
          {infoVisible ? (
            <Panel
              id="info"
              className="info-panel-host"
              defaultSize={infoSize}
              minSize={INFO_MIN}
              maxSize={INFO_MAX}
              groupResizeBehavior="preserve-pixel-size"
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
