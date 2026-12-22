import { useEffect, useState } from "react";
import { create } from "zustand";
import { useWorkspaceStore } from "./workspaceStore";

export type ActivityView =
  | "explorer"
  | "sessions"
  | "review"
  | "git"
  | "browser"
  | "manager"
  | "vm"
  | "codegraph"
  | "models"
  | "providers"
  | "settings";

export type InfoTab = "changes" | "plan" | "subagents" | "browser" | "context" | "checkpoints" | "vm";

export type InfoMode = "assistant" | "inspector";

export type CentreTabKind =
  | "session"
  | "file"
  | "review"
  | "git"
  | "output"
  | "models"
  | "providers"
  | "settings"
  | "codegraph";

export type SettingsSection =
  | "general"
  | "git"
  | "skills"
  | "mcp"
  | "hooks"
  | "memory"
  | "company"
  | "lsp"
  | "background"
  | "triggers";

export type ThemeSetting = "system" | "dark" | "light";
export type DensitySetting = "compact" | "comfortable";

export interface ReviewTarget {
  workspaceId?: string;
  changesetId?: string;
  turnId?: string;
  sessionId?: string;
}

export interface CentreTab {
  id: string;
  kind: CentreTabKind;
  ref?: string;
}

export interface OutputEntry {
  id: string;
  title: string;
  content: string;
}

// Keep the surviving React subtree mounted when the right pane moves left.
// Symbol keys are omitted from the persisted JSON layout.
export const groupViewKey = Symbol("groupViewKey");

export interface CentreGroup {
  [groupViewKey]?: number;
  tabs: CentreTab[];
  activeTabId?: string;
}

export interface WorkspaceLayout {
  activity: ActivityView;
  sideVisible: boolean;
  sideSize: number;
  infoVisible: boolean;
  infoSize: number;
  autoSize?: boolean;
  infoMode?: InfoMode;
  infoTab: InfoTab;
  groups: CentreGroup[];
  focusedGroup: number;
  lastSessionId?: string;
}

export interface PersistedUiLayout {
  version: 1;
  theme: ThemeSetting;
  density: DensitySetting;
  activeWorkspaceId?: string;
  openWorkspaceIds?: string[];
  workspaces: Record<string, WorkspaceLayout>;
}

export interface UiStoreState extends WorkspaceLayout {
  foregroundPane: "side" | "info";
  theme: ThemeSetting;
  density: DensitySetting;
  activeWorkspaceId?: string;
  openWorkspaceIds?: string[];
  layouts: Record<string, WorkspaceLayout>;
  hydrated: boolean;
  reviewTarget: ReviewTarget | null;
  settingsSection: SettingsSection;
  /** Read-only tool output shown in output tabs; in-memory only. */
  outputs: Record<string, OutputEntry>;
  setActivity(view: ActivityView): void;
  showActivity(view: ActivityView): void;
  toggleSide(): void;
  setSideVisible(visible: boolean): void;
  setSideSize(size: number): void;
  toggleInfo(): void;
  setInfoVisible(visible: boolean): void;
  setInfoSize(size: number): void;
  setInfoMode(mode: InfoMode): void;
  setInfoTab(tab: InfoTab): void;
  setTheme(theme: ThemeSetting): void;
  setDensity(density: DensitySetting): void;
  switchWorkspace(workspaceId: string): void;
  setOpenWorkspaces(ids: string[], activeWorkspaceId?: string): void;
  focusGroup(index: number): void;
  openSessionTab(workspaceId: string, sessionId: string): void;
  openFileTab(workspaceId: string, path: string): void;
  openReview(target: ReviewTarget): void;
  openGitTab(): void;
  openOutputTab(workspaceId: string, title: string, content: string): void;
  openModelsTab(): void;
  openCodegraphTab(): void;
  openProvidersTab(): void;
  openSettingsTab(): void;
  setSettingsSection(section: SettingsSection): void;
  openSettingsSection(section: SettingsSection): void;
  activateTab(groupIndex: number, tabId: string): void;
  closeTab(groupIndex: number, tabId: string): void;
  closeSessionTab(workspaceId: string, sessionId: string): void;
  closeFileTab(workspaceId: string, path: string): void;
  splitRight(): void;
  closeGroup(index: number): void;
  hydrate(json: string | undefined): void;
  serialize(): string;
}

export const SIDE_DEFAULT = 260;
export const SIDE_MIN = 200;
export const SIDE_MAX = 480;
export const INFO_DEFAULT = 340;
export const INFO_MIN = 280;
export const INFO_MAX = 560;
export const MAX_UI_LAYOUT_BYTES = 64 * 1024;
export const UI_LAYOUT_VERSION = 1 as const;

let outputCounter = 0;

function nextOutputId(): string {
  outputCounter += 1;
  return `${Date.now().toString(36)}-${outputCounter}`;
}

const ACTIVITIES: ActivityView[] = [
  "manager",
  "explorer",
  "sessions",
  "review",
  "git",
  "browser",
  "vm",
  "codegraph",
  "models",
  "providers",
  "settings",
];
const INFO_TABS: InfoTab[] = ["changes", "plan", "subagents", "browser", "context", "checkpoints", "vm"];
const INFO_MODES: InfoMode[] = ["assistant", "inspector"];
const TAB_KINDS: CentreTabKind[] = [
  "session",
  "file",
  "review",
  "git",
  "output",
  "models",
  "providers",
  "settings",
  "codegraph",
];
const THEMES: ThemeSetting[] = ["system", "dark", "light"];
const DENSITIES: DensitySetting[] = ["compact", "comfortable"];

export function clampSideSize(value: number): number {
  if (!Number.isFinite(value)) return SIDE_DEFAULT;
  return Math.min(SIDE_MAX, Math.max(SIDE_MIN, Math.round(value)));
}

export function clampInfoSize(value: number): number {
  if (!Number.isFinite(value)) return INFO_DEFAULT;
  return Math.min(INFO_MAX, Math.max(INFO_MIN, Math.round(value)));
}

export function defaultWorkspaceLayout(): WorkspaceLayout {
  return {
    activity: "explorer",
    sideVisible: true,
    sideSize: SIDE_DEFAULT,
    infoVisible: true,
    infoSize: INFO_DEFAULT,
    autoSize: true,
    infoMode: "assistant",
    infoTab: "changes",
    groups: [{ tabs: [] }],
    focusedGroup: 0,
  };
}

export function defaultPersistedLayout(): PersistedUiLayout {
  return {
    version: UI_LAYOUT_VERSION,
    theme: "dark",
    density: "compact",
    workspaces: {},
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function stringValue(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function normalizeTab(value: unknown): CentreTab | null {
  if (!isRecord(value)) return null;
  if (typeof value.kind !== "string" || !TAB_KINDS.includes(value.kind as CentreTabKind)) {
    return null;
  }
  const ref = stringValue(value.ref);
  if ((value.kind === "session" || value.kind === "file") && ref === undefined) return null;
  const generated = ref === undefined ? value.kind : `${value.kind}:${ref}`;
  const id = stringValue(value.id) ?? generated;
  return {
    id,
    kind: value.kind as CentreTabKind,
    ...(ref === undefined ? {} : { ref }),
  };
}

function normalizeGroup(value: unknown): CentreGroup {
  if (!isRecord(value) || !Array.isArray(value.tabs)) return { tabs: [] };
  const ids = new Set<string>();
  const tabs: CentreTab[] = [];
  for (const candidate of value.tabs) {
    const tab = normalizeTab(candidate);
    if (!tab || ids.has(tab.id)) continue;
    ids.add(tab.id);
    tabs.push(tab);
  }
  const activeTabId =
    typeof value.activeTabId === "string" && ids.has(value.activeTabId)
      ? value.activeTabId
      : tabs[0]?.id;
  return { tabs, ...(activeTabId === undefined ? {} : { activeTabId }) };
}

export function normalizeWorkspaceLayout(value: unknown): WorkspaceLayout {
  const base = defaultWorkspaceLayout();
  if (!isRecord(value)) return base;
  const groups: CentreGroup[] = [];
  if (Array.isArray(value.groups)) {
    for (const candidate of value.groups.slice(0, 2)) groups.push(normalizeGroup(candidate));
  }
  if (groups.length === 0) groups.push({ tabs: [] });
  const focused =
    typeof value.focusedGroup === "number" && Number.isFinite(value.focusedGroup)
      ? Math.min(groups.length - 1, Math.max(0, Math.round(value.focusedGroup)))
      : 0;
  return {
    activity: ACTIVITIES.includes(value.activity as ActivityView)
      ? (value.activity as ActivityView)
      : base.activity,
    sideVisible: typeof value.sideVisible === "boolean" ? value.sideVisible : base.sideVisible,
    sideSize: clampSideSize(typeof value.sideSize === "number" ? value.sideSize : base.sideSize),
    infoVisible:
      typeof value.infoVisible === "boolean" ? value.infoVisible : base.infoVisible,
    infoSize: clampInfoSize(typeof value.infoSize === "number" ? value.infoSize : base.infoSize),
    autoSize: value.autoSize === true,
    infoMode: INFO_MODES.includes(value.infoMode as InfoMode)
      ? (value.infoMode as InfoMode)
      : "assistant",
    infoTab: INFO_TABS.includes(value.infoTab as InfoTab)
      ? (value.infoTab as InfoTab)
      : base.infoTab,
    groups,
    focusedGroup: focused,
    ...(stringValue(value.lastSessionId) === undefined
      ? {}
      : { lastSessionId: stringValue(value.lastSessionId) }),
  };
}

export function parseUiLayout(json: string | undefined): PersistedUiLayout {
  const fallback = defaultPersistedLayout();
  if (!json || json.trim().length === 0) return fallback;
  let parsed: unknown;
  try {
    parsed = JSON.parse(json);
  } catch {
    return fallback;
  }
  if (!isRecord(parsed)) return fallback;
  const workspaces: Record<string, WorkspaceLayout> = {};
  if (isRecord(parsed.workspaces)) {
    for (const [workspaceId, layout] of Object.entries(parsed.workspaces)) {
      if (workspaceId.length > 0) workspaces[workspaceId] = normalizeWorkspaceLayout(layout);
    }
  }
  const openWorkspaceIds = Array.isArray(parsed.openWorkspaceIds)
    ? [
        ...new Set(
          parsed.openWorkspaceIds.filter(
            (id): id is string => typeof id === "string" && id.length > 0,
          ),
        ),
      ]
    : undefined;
  return {
    version: UI_LAYOUT_VERSION,
    theme: THEMES.includes(parsed.theme as ThemeSetting)
      ? (parsed.theme as ThemeSetting)
      : fallback.theme,
    density: DENSITIES.includes(parsed.density as DensitySetting)
      ? (parsed.density as DensitySetting)
      : fallback.density,
    ...(stringValue(parsed.activeWorkspaceId) === undefined
      ? {}
      : { activeWorkspaceId: stringValue(parsed.activeWorkspaceId) }),
    ...(openWorkspaceIds === undefined ? {} : { openWorkspaceIds }),
    workspaces,
  };
}

/**
 * Returns the workspace IDs to reopen automatically on startup.
 * Respects an explicitly saved empty list (user closed all workspaces) and
 * falls back to `activeWorkspaceId` for layouts saved before `openWorkspaceIds` existed.
 */
export function workspacesToRestore(layout: PersistedUiLayout): string[] {
  if (layout.openWorkspaceIds !== undefined) return layout.openWorkspaceIds;
  return layout.activeWorkspaceId ? [layout.activeWorkspaceId] : [];
}

function layoutOf(state: UiStoreState): WorkspaceLayout {
  return {
    activity: state.activity,
    sideVisible: state.sideVisible,
    sideSize: state.sideSize,
    infoVisible: state.infoVisible,
    infoSize: state.infoSize,
    autoSize: state.autoSize,
    infoMode: state.infoMode ?? "assistant",
    infoTab: state.infoTab,
    groups: state.groups,
    focusedGroup: state.focusedGroup,
    ...(state.lastSessionId === undefined ? {} : { lastSessionId: state.lastSessionId }),
  };
}

function withLayout(
  state: UiStoreState,
  patch: Partial<WorkspaceLayout>,
): Partial<UiStoreState> {
  const layout: WorkspaceLayout = { ...layoutOf(state), ...patch };
  return {
    ...patch,
    layouts: state.activeWorkspaceId
      ? { ...state.layouts, [state.activeWorkspaceId]: layout }
      : state.layouts,
  };
}

function syncActiveSession(workspaceId: string, tab: CentreTab | undefined): void {
  if (workspaceId.length === 0 || tab?.kind !== "session" || tab.ref === undefined) return;
  useWorkspaceStore.getState().setActiveSession(workspaceId, tab.ref);
}

function withOpenTab(
  state: UiStoreState,
  tab: CentreTab,
  extra: Partial<WorkspaceLayout> = {},
): Partial<UiStoreState> {
  const groupIndex = Math.min(state.groups.length - 1, Math.max(0, state.focusedGroup));
  for (let index = 0; index < state.groups.length; index += 1) {
    const group = state.groups[index];
    if (!group?.tabs.some((candidate) => candidate.id === tab.id)) continue;
    const groups = state.groups.map((candidate, candidateIndex) =>
      candidateIndex === index
        ? {
            ...candidate,
            tabs: candidate.tabs.map((entry) =>
              entry.id === tab.id ? { ...entry, ...tab } : entry,
            ),
            activeTabId: tab.id,
          }
        : candidate,
    );
    return withLayout(state, { groups, focusedGroup: index, ...extra });
  }
  const groups = state.groups.map((group, index) => {
    if (index !== groupIndex) return group;
    const tabs = group.tabs.some((candidate) => candidate.id === tab.id)
      ? group.tabs.map((candidate) => (candidate.id === tab.id ? tab : candidate))
      : [...group.tabs, tab];
    return { ...group, tabs, activeTabId: tab.id };
  });
  return withLayout(state, { groups, focusedGroup: groupIndex, ...extra });
}

function withoutTab(
  state: UiStoreState,
  groupIndex: number,
  tabId: string,
): { layout: Partial<WorkspaceLayout>; removed?: CentreTab } {
  const group = state.groups[groupIndex];
  if (!group) return { layout: {} };
  const index = group.tabs.findIndex((tab) => tab.id === tabId);
  if (index === -1) return { layout: {} };
  const removed = group.tabs[index];
  const tabs = group.tabs.filter((tab) => tab.id !== tabId);
  const nextActive =
    group.activeTabId === tabId
      ? (tabs[Math.min(index, tabs.length - 1)]?.id ?? undefined)
      : group.activeTabId;
  const groups = state.groups.map((candidate, candidateIndex) =>
    candidateIndex === groupIndex
      ? { ...candidate, tabs, ...(nextActive === undefined ? { activeTabId: undefined } : { activeTabId: nextActive }) }
      : candidate,
  );
  return { layout: { groups }, removed };
}

export function serializeUiLayout(state: UiStoreState): string {
  const layout = layoutOf(state);
  const workspaces = state.activeWorkspaceId
    ? { ...state.layouts, [state.activeWorkspaceId]: layout }
    : state.layouts;
  const data: PersistedUiLayout = {
    version: UI_LAYOUT_VERSION,
    theme: state.theme,
    density: state.density,
    ...(state.activeWorkspaceId === undefined
      ? {}
      : { activeWorkspaceId: state.activeWorkspaceId }),
    ...(state.openWorkspaceIds === undefined
      ? {}
      : { openWorkspaceIds: state.openWorkspaceIds }),
    workspaces,
  };
  const json = JSON.stringify(data);
  if (new TextEncoder().encode(json).length <= MAX_UI_LAYOUT_BYTES) return json;
  // Host caps ui_layout at 64 KiB; drop other workspaces before losing the
  // current one. shortcut: very large tab sets still shrink to the current
  // workspace, upgrade to a compact layout format if this is ever hit.
  return JSON.stringify({ ...data, workspaces: state.activeWorkspaceId ? { [state.activeWorkspaceId]: layout } : {} });
}

/** True when the session's chat tab is the visible tab of any centre group. */
export function isSessionTabVisible(groups: readonly CentreGroup[], sessionId: string): boolean {
  return groups.some((group) => {
    const active = group.tabs.find((tab) => tab.id === group.activeTabId);
    return active?.kind === "session" && active.ref === sessionId;
  });
}

export function resolveTheme(
  setting: ThemeSetting,
  prefersLight: boolean,
): "dark" | "light" {
  if (setting === "light") return "light";
  if (setting === "dark") return "dark";
  return prefersLight ? "light" : "dark";
}

export function useResolvedTheme(): "dark" | "light" {
  const setting = useUiStore((state) => state.theme);
  const [prefersLight, setPrefersLight] = useState(
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-color-scheme: light)").matches,
  );
  useEffect(() => {
    if (setting !== "system" || typeof window === "undefined") return;
    if (typeof window.matchMedia !== "function") return;
    const query = window.matchMedia("(prefers-color-scheme: light)");
    const update = (): void => setPrefersLight(query.matches);
    update();
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, [setting]);
  return resolveTheme(setting, prefersLight);
}

export const useUiStore = create<UiStoreState>()((set, get) => ({
  ...defaultWorkspaceLayout(),
  foregroundPane: "side",
  theme: "dark",
  density: "compact",
  layouts: {},
  hydrated: false,
  reviewTarget: null,
  settingsSection: "general",
  outputs: {},

  setActivity(view) {
    set(withLayout(get(), { activity: view }));
  },

  showActivity(view) {
    set({ ...withLayout(get(), { activity: view, sideVisible: true }), foregroundPane: "side" });
  },

  toggleSide() {
    set(withLayout(get(), { sideVisible: !get().sideVisible }));
  },

  setSideVisible(visible) {
    set(withLayout(get(), { sideVisible: visible }));
  },

  setSideSize(size) {
    set(withLayout(get(), { sideSize: clampSideSize(size), autoSize: false }));
  },

  toggleInfo() {
    set(withLayout(get(), { infoVisible: !get().infoVisible }));
  },

  setInfoVisible(visible) {
    set({ ...withLayout(get(), { infoVisible: visible }), foregroundPane: "info" });
  },

  setInfoSize(size) {
    set(withLayout(get(), { infoSize: clampInfoSize(size), autoSize: false }));
  },

  setInfoMode(mode) {
    set(withLayout(get(), { infoMode: mode }));
  },

  setInfoTab(tab) {
    set(withLayout(get(), { infoMode: "inspector", infoTab: tab }));
  },

  setTheme(theme) {
    set({ theme });
  },

  setDensity(density) {
    set({ density });
  },

  switchWorkspace(workspaceId) {
    const state = get();
    if (state.activeWorkspaceId === workspaceId) return;
    const layouts = { ...state.layouts };
    if (state.activeWorkspaceId) layouts[state.activeWorkspaceId] = layoutOf(state);
    const next = layouts[workspaceId] ?? defaultWorkspaceLayout();
    const reviewTab = next.groups
      .flatMap((group) => group.tabs)
      .find((tab) => tab.kind === "review" && tab.ref);
    set({
      ...next,
      foregroundPane: "side",
      activeWorkspaceId: workspaceId,
      layouts,
      reviewTarget: reviewTab?.ref ? { changesetId: reviewTab.ref } : null,
    });
  },

  setOpenWorkspaces(ids, activeWorkspaceId) {
    const openWorkspaceIds = [...new Set(ids.filter((id) => id.length > 0))];
    const state = get();
    const layouts = { ...state.layouts };
    if (state.activeWorkspaceId) layouts[state.activeWorkspaceId] = layoutOf(state);

    if (openWorkspaceIds.length === 0) {
      set({
        openWorkspaceIds: [],
        activeWorkspaceId: undefined,
        layouts,
        reviewTarget: null,
      });
      return;
    }

    const nextActive =
      activeWorkspaceId && openWorkspaceIds.includes(activeWorkspaceId)
        ? activeWorkspaceId
        : state.activeWorkspaceId && openWorkspaceIds.includes(state.activeWorkspaceId)
          ? state.activeWorkspaceId
          : openWorkspaceIds[0];

    if (nextActive && nextActive !== state.activeWorkspaceId) {
      const next = layouts[nextActive] ?? defaultWorkspaceLayout();
      const reviewTab = next.groups
        .flatMap((group) => group.tabs)
        .find((tab) => tab.kind === "review" && tab.ref);
      set({
        ...next,
        foregroundPane: "side",
        activeWorkspaceId: nextActive,
        openWorkspaceIds,
        layouts,
        reviewTarget: reviewTab?.ref ? { changesetId: reviewTab.ref } : null,
      });
      return;
    }

    set({ openWorkspaceIds, layouts });
  },

  focusGroup(index) {
    if (!Number.isFinite(index)) return;
    const focusedGroup = Math.min(get().groups.length - 1, Math.max(0, Math.round(index)));
    set(withLayout(get(), { focusedGroup }));
  },

  openSessionTab(workspaceId, sessionId) {
    if (get().activeWorkspaceId !== workspaceId) get().switchWorkspace(workspaceId);
    const tab: CentreTab = { id: `session:${sessionId}`, kind: "session", ref: sessionId };
    set(withOpenTab(get(), tab, { lastSessionId: sessionId }));
    syncActiveSession(workspaceId, tab);
  },

  openFileTab(workspaceId, path) {
    if (get().activeWorkspaceId !== workspaceId) get().switchWorkspace(workspaceId);
    set(withOpenTab(get(), { id: `file:${path}`, kind: "file", ref: path }));
  },

  openGitTab() {
    set(withOpenTab(get(), { id: "git", kind: "git" }, { activity: "git" }));
  },

  openReview(target) {
    if (target.workspaceId && get().activeWorkspaceId !== target.workspaceId) {
      get().switchWorkspace(target.workspaceId);
    }
    const ref = target.changesetId ?? target.turnId;
    set({
      ...withOpenTab(get(), {
        id: "review",
        kind: "review",
        ...(ref === undefined ? {} : { ref }),
      }),
      reviewTarget: target,
    });
  },

  openOutputTab(workspaceId, title, content) {
    if (get().activeWorkspaceId !== workspaceId) get().switchWorkspace(workspaceId);
    const id = `output:${nextOutputId()}`;
    set({
      ...withOpenTab(get(), { id, kind: "output", ref: id }),
      outputs: {
        ...get().outputs,
        [id]: { id, title, content },
      },
    });
  },

  openModelsTab() {
    set(withOpenTab(get(), { id: "models", kind: "models" }, { activity: "models" }));
  },

  openCodegraphTab() {
    set(withOpenTab(get(), { id: "codegraph", kind: "codegraph" }, { activity: "codegraph" }));
  },

  openProvidersTab() {
    set(withOpenTab(get(), { id: "providers", kind: "providers" }, { activity: "providers" }));
  },

  openSettingsTab() {
    set(withOpenTab(get(), { id: "settings", kind: "settings" }));
  },

  setSettingsSection(section) {
    set({ settingsSection: section });
  },

  openSettingsSection(section) {
    set({
      ...withOpenTab(get(), { id: "settings", kind: "settings" }, { activity: "settings" }),
      settingsSection: section,
    });
  },

  activateTab(groupIndex, tabId) {
    const group = get().groups[groupIndex];
    if (!group?.tabs.some((tab) => tab.id === tabId)) return;
    const tab = group.tabs.find((candidate) => candidate.id === tabId);
    const groups = get().groups.map((candidate, index) =>
      index === groupIndex ? { ...candidate, activeTabId: tabId } : candidate,
    );
    set(
      withLayout(get(), {
        groups,
        focusedGroup: groupIndex,
        ...(tab?.kind === "models" || tab?.kind === "providers" || tab?.kind === "codegraph" ? { activity: tab.kind } : {}),
        ...(tab?.kind === "session" && tab.ref ? { lastSessionId: tab.ref } : {}),
      }),
    );
    if (tab?.kind === "session" && get().activeWorkspaceId !== undefined) {
      syncActiveSession(get().activeWorkspaceId as string, tab);
    }
  },

  closeTab(groupIndex, tabId) {
    const result = withoutTab(get(), groupIndex, tabId);
    if (!result.removed) return;
    set(withLayout(get(), result.layout));
  },

  closeSessionTab(workspaceId, sessionId) {
    const id = `session:${sessionId}`;
    for (let index = 0; index < get().groups.length; index += 1) {
      if (get().groups[index]?.tabs.some((tab) => tab.id === id)) {
        get().closeTab(index, id);
        return;
      }
    }
    void workspaceId;
  },

  closeFileTab(workspaceId, path) {
    const id = `file:${path}`;
    for (let index = 0; index < get().groups.length; index += 1) {
      if (get().groups[index]?.tabs.some((tab) => tab.id === id)) {
        get().closeTab(index, id);
        return;
      }
    }
    void workspaceId;
  },

  splitRight() {
    const state = get();
    if (state.groups.length >= 2) {
      set(withLayout(state, { focusedGroup: 1 }));
      return;
    }
    const key = state.groups[0]?.[groupViewKey] ?? 0;
    set(withLayout(state, { groups: [...state.groups, { tabs: [], [groupViewKey]: 1 - key }], focusedGroup: 1 }));
  },

  closeGroup(index) {
    const state = get();
    const closing = state.groups[index];
    const other = state.groups[1 - index];
    if (state.groups.length !== 2 || !closing || !other) return;
    const keep = other.tabs.length ? other : closing;
    const ids = new Set(other.tabs.map(tab => tab.id));
    const tabs = [...other.tabs, ...closing.tabs.filter(tab => !ids.has(tab.id))];
    const merged = {
      ...keep,
      [groupViewKey]: keep[groupViewKey] ?? state.groups.indexOf(keep),
      tabs,
    };
    set(withLayout(state, { groups: [merged], focusedGroup: 0 }));
    if (merged.activeTabId) get().activateTab(0, merged.activeTabId);
  },

  hydrate(json) {
    const parsed = parseUiLayout(json);
    const active = parsed.activeWorkspaceId
      ? parsed.workspaces[parsed.activeWorkspaceId]
      : undefined;
    const layout = active ?? defaultWorkspaceLayout();
    const reviewTab = layout.groups
      .flatMap((group) => group.tabs)
      .find((tab) => tab.kind === "review" && tab.ref);
    set({
      ...layout,
      theme: parsed.theme,
      density: parsed.density,
      activeWorkspaceId: parsed.activeWorkspaceId,
      openWorkspaceIds: parsed.openWorkspaceIds,
      layouts: parsed.workspaces,
      hydrated: true,
      reviewTarget:
        reviewTab?.ref === undefined
          ? null
          : {
              ...(parsed.activeWorkspaceId === undefined
                ? {}
                : { workspaceId: parsed.activeWorkspaceId }),
              changesetId: reviewTab.ref,
            },
    });
  },

  serialize() {
    return serializeUiLayout(get());
  },
}));
