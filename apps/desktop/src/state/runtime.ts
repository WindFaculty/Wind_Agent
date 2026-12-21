import type {
  ContentBlock,
  HostPermissionMode,
  ModelRef,
  SessionExecution,
  SessionLoadResult,
  SessionSummary,
  StorageMode,
  WorkspaceSummary,
} from "../generated/protocol";
import type { HostClient } from "../ipc/host";
import { getHost } from "../ipc/host";
import { vi } from "../i18n/vi";
import { useAssistantStore } from "./assistantStore";
import { useBrowserStore } from "./browserStore";
import { disabledKeys, useCatalogStore } from "./catalogStore";
import { modelRefKey } from "../features/models/autoModel";
import { useAttentionStore } from "./attentionStore";
import { useHostStore } from "./hostStore";
import { useManagerStore } from "./managerStore";
import { useOrchestrationStore } from "./orchestrationStore";
import { useReviewStore } from "./reviewStore";
import { lastUserContent, useSessionStore } from "./sessionStore";
import { useSettingsStore } from "./settingsStore";
import {
  parseUiLayout,
  serializeUiLayout,
  useUiStore,
  workspacesToRestore,
} from "./uiStore";
import { useWorkspaceStore } from "./workspaceStore";

let client: HostClient | null = null;
let started = false;
let lastPersistedLayout: string | null = null;
let pendingLayoutTimer: ReturnType<typeof setTimeout> | undefined;

export function flushUiLayout(): void {
  if (pendingLayoutTimer !== undefined) {
    clearTimeout(pendingLayoutTimer);
    pendingLayoutTimer = undefined;
  }
  const host = client;
  const ui = useUiStore.getState();
  if (!host || !ui.hydrated) return;
  const json = serializeUiLayout(ui);
  if (json === lastPersistedLayout) return;
  lastPersistedLayout = json;
  void useSettingsStore
    .getState()
    .updateFresh(host, (settings) => ({ ...settings, ui_layout: json }))
    .catch(() => {
      if (lastPersistedLayout === json) lastPersistedLayout = null;
    });
}

export function startUiLayoutPersistence(): () => void {
  const schedule = (): void => {
    const ui = useUiStore.getState();
    if (!ui.hydrated) return;
    const json = serializeUiLayout(ui);
    if (json === lastPersistedLayout) return;
    if (pendingLayoutTimer !== undefined) clearTimeout(pendingLayoutTimer);
    pendingLayoutTimer = setTimeout(() => {
      pendingLayoutTimer = undefined;
      flushUiLayout();
    }, 400);
  };
  const unsubscribe = useUiStore.subscribe(schedule);
  const onVisibilityChange = (): void => {
    if (typeof document !== "undefined" && document.visibilityState === "hidden") {
      flushUiLayout();
    }
  };
  if (typeof window !== "undefined") {
    window.addEventListener("pagehide", flushUiLayout);
    window.addEventListener("beforeunload", flushUiLayout);
  }
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibilityChange);
  }
  return () => {
    unsubscribe();
    if (typeof window !== "undefined") {
      window.removeEventListener("pagehide", flushUiLayout);
      window.removeEventListener("beforeunload", flushUiLayout);
    }
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibilityChange);
    }
    flushUiLayout();
  };
}

export function activeHost(): HostClient {
  if (!client) throw new Error("Runtime host chưa kết nối");
  return client;
}

export function sessionLoader(host: HostClient, sessionId: string) {
  return async (afterSeq: number): Promise<SessionLoadResult> =>
    host.call("session/load", {
      session_id: sessionId,
      after_seq: afterSeq,
      limit: 500,
    });
}

export function historyLoader(host: HostClient, sessionId: string) {
  return async (beforeSeq?: number): Promise<SessionLoadResult> =>
    host.call("session/load", {
      session_id: sessionId,
      limit: 500,
      ...(beforeSeq === undefined ? {} : { before_seq: beforeSeq }),
    });
}

async function hydrateTree(host: HostClient, workspaceId: string): Promise<void> {
  const store = useWorkspaceStore.getState();
  store.setTreeLoading(workspaceId, "", true);
  try {
    const tree = await host.call("fs/tree", { workspace_id: workspaceId, path: "", depth: 1 });
    store.setTree(workspaceId, "", tree.entries);
  } catch (error) {
    store.setTreeError(
      workspaceId,
      "",
      error instanceof Error ? error.message : String(error),
    );
  }
}

async function hydrateSessions(host: HostClient, workspaceId: string): Promise<void> {
  const store = useWorkspaceStore.getState();
  store.setSessionsLoading(workspaceId, true);
  try {
    const sessions = await host.call("session/list", { workspace_id: workspaceId });
    store.setSessions(workspaceId, sessions.sessions);
  } catch (error) {
    store.setSessionsError(
      workspaceId,
      error instanceof Error ? error.message : String(error),
    );
  }
}

async function hydrateWorkspace(host: HostClient, workspaceId: string): Promise<void> {
  void hydrateSessions(host, workspaceId);
  await hydrateTree(host, workspaceId);
}

function workspaceIdForSession(sessionId: string): string | undefined {
  const state = useWorkspaceStore.getState();
  for (const [workspaceId, entry] of Object.entries(state.workspaces)) {
    if (entry.sessions.some((session) => session.session_id === sessionId)) {
      return workspaceId;
    }
  }
  for (const [workspaceId, activeId] of Object.entries(state.activeSessionByWorkspace)) {
    if (activeId === sessionId) return workspaceId;
  }
  return state.activeWorkspaceId;
}

function handleEnvelope(host: HostClient, envelope: Parameters<Parameters<HostClient["subscribe"]>[0]>[0]): void {
  if (envelope.method === "session/update") {
    const { session_id, seq, update } = envelope.params;
    useSessionStore.getState().ingest(session_id, seq, update, sessionLoader(host, session_id));
    if (update.type === "browser_step") {
      useBrowserStore.getState().applyBrowserStep(session_id, seq, update);
    }
    if (update.type === "changeset_applied") {
      for (const workspaceId of Object.keys(useWorkspaceStore.getState().workspaces)) {
        void useReviewStore.getState().refresh(host, workspaceId).catch(() => {});
      }
    }
    if (update.type === "memory_updated") {
      useHostStore.getState().applyMemoryUpdated(update, workspaceIdForSession(session_id));
    }
    return;
  }
  if (envelope.method === "browser/update") {
    useBrowserStore.getState().applyBrowserUpdate(envelope.params);
    return;
  }
  if (envelope.method === "assistant/update") {
    useAssistantStore.getState().applyUpdate(envelope.params.update);
    return;
  }
  if (envelope.method === "mcp/status") {
    useHostStore.getState().applyMcpStatus(envelope.params);
    return;
  }
  if (envelope.method === "lsp/status") {
    useHostStore.getState().applyLspStatus(envelope.params);
    return;
  }
  if (envelope.method === "skills/changed") {
    useHostStore.getState().bumpSkillsRevision(envelope.params.workspace_id);
    return;
  }
  if (envelope.method === "orch/update") {
    useOrchestrationStore.getState().applyUpdate(host, envelope.params);
    useAttentionStore.getState().applyOrchUpdate(host, envelope.params);
    return;
  }
  if (
    envelope.method === "schedules/changed" ||
    envelope.method === "runs/changed" ||
    envelope.method === "approvals/changed"
  ) {
    useManagerStore.getState().handleEvent(host, envelope);
    if (envelope.method === "approvals/changed") {
      useAttentionStore.getState().applyApprovalsChanged(host);
    }
    return;
  }
  if (envelope.method === "workspace/update") {
    const { workspace_id, seq, update } = envelope.params;
    useWorkspaceStore.getState().applyUpdate(workspace_id, seq, update);
    if (update.type === "review_changed") {
      void useReviewStore.getState().refresh(host, workspace_id).catch(() => {});
      void useReviewStore.getState().get(host, update.changeset_id).catch(() => {});
    }
    return;
  }
  const update = envelope.params.update;
  if ("seq" in envelope.params) {
    useHostStore.getState().applyUpdate(envelope.params.seq, update as never);
    if (update.type === "look_around_changed") {
      useAttentionStore.getState().applyLookAroundChanged(host);
    }
  } else {
    useHostStore.getState().disconnected();
  }
}

export async function restoreOpenWorkspaces(
  host: HostClient,
  workspaces: WorkspaceSummary[],
  uiLayoutJson: string | undefined,
): Promise<string[]> {
  const uiBefore = useUiStore.getState();
  const managerWasOpen = !uiBefore.hydrated && uiBefore.activity === "manager" && uiBefore.sideVisible;
  if (!uiBefore.hydrated) {
    uiBefore.hydrate(uiLayoutJson);
    if (managerWasOpen) useUiStore.getState().showActivity("manager");
  }

  const parsed = parseUiLayout(uiLayoutJson);
  const alreadyOpen = workspaces
    .filter((workspace) => workspace.is_open)
    .map((workspace) => workspace.workspace_id);

  if (alreadyOpen.length > 0) {
    const activeId =
      parsed.activeWorkspaceId && alreadyOpen.includes(parsed.activeWorkspaceId)
        ? parsed.activeWorkspaceId
        : alreadyOpen[0];
    if (activeId) {
      useWorkspaceStore.getState().setActive(activeId);
      useUiStore.getState().setOpenWorkspaces(alreadyOpen, activeId);
      if (managerWasOpen) useUiStore.getState().showActivity("manager");
    }
    return alreadyOpen;
  }

  const targetIds = workspacesToRestore(parsed);
  if (targetIds.length === 0) return [];

  const recentById = new Map(workspaces.map((workspace) => [workspace.workspace_id, workspace]));
  const restoredIds: string[] = [];
  for (const id of targetIds) {
    const summary = recentById.get(id);
    if (!summary) continue;
    try {
      const openedId = await openWorkspaceWith(host, summary.root, { syncUi: false });
      if (!restoredIds.includes(openedId)) restoredIds.push(openedId);
    } catch {
      // Folder may have been moved or removed since the last session; skip it.
    }
  }

  if (restoredIds.length > 0) {
    const activeId =
      parsed.activeWorkspaceId && restoredIds.includes(parsed.activeWorkspaceId)
        ? parsed.activeWorkspaceId
        : restoredIds[0]!;
    useWorkspaceStore.getState().setActive(activeId);
    useUiStore.getState().setOpenWorkspaces(restoredIds, activeId);
    if (managerWasOpen) useUiStore.getState().showActivity("manager");
  } else {
    useUiStore.getState().setOpenWorkspaces([], undefined);
  }
  return restoredIds;
}

export async function startRuntime(): Promise<void> {
  if (started && useHostStore.getState().phase !== "disconnected") return;
  started = true;
  const hostStore = useHostStore.getState();
  hostStore.setPhase("starting");
  useOrchestrationStore.getState().reset();
  useAttentionStore.getState().reset();
  try {
    const host = await getHost();
    client = host;
    hostStore.setMode(host.mode);
    host.subscribe((envelope) => handleEnvelope(host, envelope));
    const status = await host.call("host/status", {});
    void useManagerStore.getState().refreshSummary(host);
    await useSettingsStore.getState().load(host);
    const [workspaces, models] = await Promise.all([
      host.call("workspace/list", {}),
      host.call("models/list", {}),
    ]);
    useWorkspaceStore.getState().setRecent(workspaces.workspaces);
    useCatalogStore.getState().setModels(models.models);
    const alreadyOpen = new Set(
      workspaces.workspaces
        .filter((workspace) => workspace.is_open)
        .map((workspace) => workspace.workspace_id),
    );
    const savedLayout = useSettingsStore.getState().settings.ui_layout;
    const savedOpenIds = parseUiLayout(savedLayout).openWorkspaceIds;
    const restoredIds = await restoreOpenWorkspaces(host, workspaces.workspaces, savedLayout);
    const unchanged =
      savedOpenIds !== undefined &&
      savedOpenIds.length === restoredIds.length &&
      savedOpenIds.every((id, index) => id === restoredIds[index]);
    if (unchanged || (savedLayout === undefined && restoredIds.length === 0)) {
      lastPersistedLayout = useUiStore.getState().hydrated
        ? serializeUiLayout(useUiStore.getState())
        : null;
    } else {
      lastPersistedLayout = null;
      flushUiLayout();
    }
    hostStore.applyStatus(status);
    void host
      .call("mcp/list", {})
      .then((mcp) => hostStore.setMcpServers(mcp.servers))
      .catch(() => {});
    for (const workspace of workspaces.workspaces) {
      if (alreadyOpen.has(workspace.workspace_id)) void hydrateWorkspace(host, workspace.workspace_id);
    }
  } catch (error) {
    started = false;
    useHostStore.getState().disconnected(error instanceof Error ? error.message : String(error));
  }
}

export async function openWorkspaceWith(
  host: HostClient,
  path: string,
  options?: { syncUi?: boolean },
): Promise<string> {
  const result = await host.call("workspace/open", { path });
  useWorkspaceStore.getState().upsert({ ...result, is_open: true });
  if (options?.syncUi !== false) {
    const wsState = useWorkspaceStore.getState();
    useUiStore.getState().setOpenWorkspaces(wsState.order, result.workspace_id);
    flushUiLayout();
  }
  void hydrateSessions(host, result.workspace_id);
  void useReviewStore.getState().refresh(host, result.workspace_id).catch(() => {});
  await hydrateTree(host, result.workspace_id);
  return result.workspace_id;
}

export async function openWorkspace(path: string): Promise<string> {
  return openWorkspaceWith(activeHost(), path);
}

export async function closeWorkspace(workspaceId: string): Promise<void> {
  const host = activeHost();
  await host.call("workspace/close", { workspace_id: workspaceId });
  useWorkspaceStore.getState().removeOpen(workspaceId);
  const wsState = useWorkspaceStore.getState();
  useUiStore.getState().setOpenWorkspaces(wsState.order, wsState.activeWorkspaceId);
  flushUiLayout();
}

export async function ensureTree(workspaceId: string, path: string): Promise<void> {
  const host = activeHost();
  useWorkspaceStore.getState().setTreeLoading(workspaceId, path, true);
  try {
    const result = await host.call("fs/tree", {
      workspace_id: workspaceId,
      path,
      depth: 1,
    });
    useWorkspaceStore.getState().setTree(workspaceId, path, result.entries);
  } catch (error) {
    useWorkspaceStore
      .getState()
      .setTreeError(workspaceId, path, error instanceof Error ? error.message : String(error));
  }
}

function defaultModel(): ModelRef | null {
  const settings = useSettingsStore.getState().settings;
  const preferred = settings.default_model;
  const models = useCatalogStore.getState().models;
  const disabled = disabledKeys(models, settings);
  if (preferred && !disabled.has(modelRefKey(preferred)) &&
    (preferred.provider_id === "auto" || models.some(m => modelRefKey(m) === modelRefKey(preferred)))) return preferred;
  const model = models.find(m => !disabled.has(modelRefKey(m)));
  return model ? { provider_id: model.provider_id, model_id: model.model_id } : null;
}

export interface CreateSessionVmOptions {
  preset: "default" | "proxy_only" | "offline";
  root_workload: boolean;
  processors: number;
  ram_mib: number;
  ram_max_mib?: number;
  scratch_gib: number;
  gui?: boolean;
}

export interface CreateSessionHostOptions {
  execution: "host";
  host_permission_mode?: HostPermissionMode;
}

export type CreateSessionOptions = CreateSessionVmOptions | CreateSessionHostOptions;

function isHostSessionOptions(
  options: CreateSessionOptions | undefined,
): options is CreateSessionHostOptions {
  return options !== undefined && "execution" in options && options.execution === "host";
}

export async function createSessionWith(
  host: HostClient,
  workspaceId: string,
  title?: string,
  options?: CreateSessionOptions,
): Promise<string> {
  const modelRef = defaultModel();
  if (!modelRef) throw new Error("Chưa có model khả dụng");
  const settings = useSettingsStore.getState().settings;
  const workspace = useWorkspaceStore.getState().workspaces[workspaceId];
  const resolvedTitle = title ?? vi.session.newTitle((workspace?.sessions.length ?? 0) + 1);
  const defaultExecution: SessionExecution = settings.default_execution ?? "vm";
  const requestedExecution: SessionExecution = isHostSessionOptions(options)
    ? "host"
    : options !== undefined
      ? "vm"
      : defaultExecution;
  const hostPermissionMode: HostPermissionMode | undefined = isHostSessionOptions(options)
    ? (options.host_permission_mode ?? "auto")
    : undefined;
  const result = await host.call("session/new", {
    workspace_id: workspaceId,
    model_ref: modelRef,
    title: resolvedTitle,
    execution: requestedExecution,
    ...(hostPermissionMode === undefined ? {} : { host_permission_mode: hostPermissionMode }),
    ...(options !== undefined && !isHostSessionOptions(options)
      ? {
          vm: {
            processors: options.processors,
            ram_mib: options.ram_mib,
            ...(options.ram_max_mib === undefined
              ? {}
              : { ram_max_mib: options.ram_max_mib }),
            scratch_gib: options.scratch_gib,
            root_workload: options.root_workload,
            network: options.preset,
            gui: options.gui ?? false,
          },
        }
      : {}),
  });
  const effectiveExecution: SessionExecution = result.execution ?? requestedExecution;
  const sharedVm =
    effectiveExecution === "vm" && (settings.agent_vm?.shared_sessions ?? true);
  const summary: SessionSummary = {
    session_id: result.session_id,
    workspace_id: workspaceId,
    title: resolvedTitle,
    updated_ms: Date.now(),
    execution: effectiveExecution,
    ...(sharedVm ? { shared_vm: true } : {}),
  };
  useWorkspaceStore.getState().upsertSession(workspaceId, summary);
  useWorkspaceStore.getState().setActiveSession(workspaceId, result.session_id);
  useSessionStore.getState().markLoaded(result.session_id, modelRef);
  if (result.fallback_reason) {
    useSessionStore.getState().setFallbackNotice(result.session_id, result.fallback_reason);
  }
  useUiStore.getState().openSessionTab(workspaceId, result.session_id);
  return result.session_id;
}

export async function createSession(
  workspaceId: string,
  title?: string,
  vmOptions?: CreateSessionOptions,
): Promise<string> {
  return createSessionWith(activeHost(), workspaceId, title, vmOptions);
}

export async function selectSession(workspaceId: string, sessionId: string): Promise<void> {
  useWorkspaceStore.getState().setActiveSession(workspaceId, sessionId);
  useUiStore.getState().openSessionTab(workspaceId, sessionId);
  const host = activeHost();
  await useSessionStore
    .getState()
    .loadHistory(sessionId, historyLoader(host, sessionId), true);
}

export async function sendPrompt(
  sessionId: string,
  content: ContentBlock[],
  modelRef?: ModelRef,
): Promise<string> {
  const host = activeHost();
  useSessionStore.getState().markLoaded(sessionId);
  const result = await host.call("session/prompt", {
    session_id: sessionId,
    client_request_id: crypto.randomUUID(),
    content,
    ...(modelRef === undefined ? {} : { model_ref: modelRef }),
  });
  return result.turn_id;
}

export async function steerSession(
  sessionId: string,
  content: ContentBlock[],
): Promise<boolean> {
  const session = useSessionStore.getState().sessions[sessionId];
  const turnId = session?.currentTurnId;
  if (!turnId) return false;
  const result = await activeHost().call("session/steer", {
    session_id: sessionId,
    turn_id: turnId,
    client_request_id: crypto.randomUUID(),
    content,
  });
  return result.accepted;
}

export async function cancelSession(sessionId: string): Promise<void> {
  const session = useSessionStore.getState().sessions[sessionId];
  const turnId = session?.currentTurnId;
  if (!turnId) return;
  await activeHost().call("session/cancel", { session_id: sessionId, turn_id: turnId });
}

export async function retryTurn(sessionId: string, turnId: string): Promise<string | null> {
  const session = useSessionStore.getState().sessions[sessionId];
  if (!session) return null;
  const content = lastUserContent(session, turnId);
  if (!content) return null;
  return sendPrompt(sessionId, content, session.modelRef);
}

export async function setSessionModel(sessionId: string, modelRef: ModelRef): Promise<void> {
  await activeHost().call("session/set_model", { session_id: sessionId, model_ref: modelRef });
  const session = useSessionStore.getState().sessions[sessionId];
  if (session) useSessionStore.getState().markLoaded(sessionId, modelRef);
}

export async function loadMoreHistory(sessionId: string): Promise<void> {
  await useSessionStore
    .getState()
    .loadMore(sessionId, historyLoader(activeHost(), sessionId));
}

export async function setWorkspaceStorage(
  workspaceId: string,
  mode: StorageMode,
): Promise<void> {
  await activeHost().call("workspace/set_storage", { workspace_id: workspaceId, mode });
  useWorkspaceStore.getState().setStorageMode(workspaceId, mode);
}
