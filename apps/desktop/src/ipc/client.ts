import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  AgentsListResult,
  BlobReadParams,
  BlobReadResult,
  BrowserOpenProfileParams,
  BrowserOpenProfileResult,
  BrowserRunParams,
  BrowserRunResult,
  BrowserStatusParams,
  BrowserStatusResult,
  BrowserUpdate,
  BudgetsStatusParams,
  BudgetsStatusResult,
  ChangesetGetParams,
  ChangesetGetResult,
  ChangesetListParams,
  ChangesetListResult,
  ChangesetReviewParams,
  ChangesetReviewResult,
  AgentsListParams,
  CredentialsDeleteParams,
  CredentialsDeleteResult,
  CredentialsPromptParams,
  CredentialsPromptResult,
  CredentialsStatusParams,
  CredentialsStatusResult,
  ErrorCode,
  FsReadParams,
  FsReadResult,
  FsSearchParams,
  FsSearchResult,
  FsTreeParams,
  FsTreeResult,
  FsWriteParams,
  FsWriteResult,
  HealthParams,
  HealthResult,
  HostStatusParams,
  HostStatusResult,
  HostUpdateNotification,
  ModelsListParams,
  ModelsListResult,
  ModelsRefreshParams,
  ModelsRefreshResult,
  OllamaPullParams,
  OllamaPullResult,
  OllamaStatusParams,
  OllamaStatusResult,
  PermissionRespondParams,
  PermissionRespondResult,
  ProvidersListParams,
  ProvidersListResult,
  ProvidersRemoveParams,
  ProvidersRemoveResult,
  ProvidersTestParams,
  ProvidersTestResult,
  ProvidersUpsertParams,
  ProvidersUpsertResult,
  SessionCancelParams,
  SessionCancelResult,
  SessionCompactParams,
  SessionCompactResult,
  SessionDeleteParams,
  SessionDeleteResult,
  SessionListParams,
  SessionListResult,
  SessionLoadParams,
  SessionLoadResult,
  SessionNewParams,
  SessionNewResult,
  SessionPromptParams,
  SessionPromptResult,
  SessionRenameParams,
  SessionRenameResult,
  SessionResumeParams,
  SessionResumeResult,
  SessionSetModelParams,
  SessionSetModelResult,
  SessionUpdateNotification,
  SettingsGetParams,
  SettingsGetResult,
  SettingsUpdateParams,
  SettingsUpdateResult,
  UsageSummaryParams,
  UsageSummaryResult,
  WorkspaceCloseParams,
  WorkspaceCloseResult,
  WorkspaceListParams,
  WorkspaceListResult,
  WorkspaceOpenParams,
  WorkspaceOpenResult,
  WorkspaceSetStorageParams,
  WorkspaceSetStorageResult,
  WorkspaceUpdateNotification,
} from "../generated/protocol";

/** Error object returned by the `rpc_call` bridge command. */
export interface RpcError {
  code: number;
  message: string;
  data?: ErrorCode;
}

export class RpcCallError extends Error {
  readonly code: number;
  readonly data?: ErrorCode;

  constructor(error: RpcError) {
    super(error.message);
    this.name = "RpcCallError";
    this.code = error.code;
    this.data = error.data;
  }
}

function toRpcError(value: unknown): RpcError {
  if (typeof value === "object" && value !== null) {
    const record = value as Record<string, unknown>;
    if (typeof record.code === "number" && typeof record.message === "string") {
      return {
        code: record.code,
        message: record.message,
        ...(record.data === undefined ? {} : { data: record.data as ErrorCode }),
      };
    }
  }
  return {
    code: -32603,
    message: value instanceof Error ? value.message : String(value),
  };
}

/**
 * Method → params/result map for the exposed v3 client methods. `initialize`
 * and `shutdown` are bridge-owned and deliberately absent.
 */
export interface MethodTypes {
  health: { params: HealthParams; result: HealthResult };
  "host/status": { params: HostStatusParams; result: HostStatusResult };
  "workspace/open": { params: WorkspaceOpenParams; result: WorkspaceOpenResult };
  "workspace/close": { params: WorkspaceCloseParams; result: WorkspaceCloseResult };
  "workspace/list": { params: WorkspaceListParams; result: WorkspaceListResult };
  "workspace/set_storage": {
    params: WorkspaceSetStorageParams;
    result: WorkspaceSetStorageResult;
  };
  "fs/tree": { params: FsTreeParams; result: FsTreeResult };
  "fs/read": { params: FsReadParams; result: FsReadResult };
  "fs/write": { params: FsWriteParams; result: FsWriteResult };
  "fs/search": { params: FsSearchParams; result: FsSearchResult };
  "session/new": { params: SessionNewParams; result: SessionNewResult };
  "session/list": { params: SessionListParams; result: SessionListResult };
  "session/load": { params: SessionLoadParams; result: SessionLoadResult };
  "session/prompt": { params: SessionPromptParams; result: SessionPromptResult };
  "session/cancel": { params: SessionCancelParams; result: SessionCancelResult };
  "session/set_model": { params: SessionSetModelParams; result: SessionSetModelResult };
  "session/resume": { params: SessionResumeParams; result: SessionResumeResult };
  "session/compact": { params: SessionCompactParams; result: SessionCompactResult };
  "session/delete": { params: SessionDeleteParams; result: SessionDeleteResult };
  "session/rename": { params: SessionRenameParams; result: SessionRenameResult };
  "permission/respond": { params: PermissionRespondParams; result: PermissionRespondResult };
  "changeset/list": { params: ChangesetListParams; result: ChangesetListResult };
  "changeset/get": { params: ChangesetGetParams; result: ChangesetGetResult };
  "changeset/review": { params: ChangesetReviewParams; result: ChangesetReviewResult };
  "models/list": { params: ModelsListParams; result: ModelsListResult };
  "models/refresh": { params: ModelsRefreshParams; result: ModelsRefreshResult };
  "providers/list": { params: ProvidersListParams; result: ProvidersListResult };
  "providers/upsert": { params: ProvidersUpsertParams; result: ProvidersUpsertResult };
  "providers/remove": { params: ProvidersRemoveParams; result: ProvidersRemoveResult };
  "providers/test": { params: ProvidersTestParams; result: ProvidersTestResult };
  "ollama/status": { params: OllamaStatusParams; result: OllamaStatusResult };
  "ollama/pull": { params: OllamaPullParams; result: OllamaPullResult };
  "budgets/status": { params: BudgetsStatusParams; result: BudgetsStatusResult };
  "browser/status": { params: BrowserStatusParams; result: BrowserStatusResult };
  "browser/open_profile": { params: BrowserOpenProfileParams; result: BrowserOpenProfileResult };
  "browser/takeover": { params: BrowserRunParams; result: BrowserRunResult };
  "browser/resume": { params: BrowserRunParams; result: BrowserRunResult };
  "browser/stop": { params: BrowserRunParams; result: BrowserRunResult };
  // The bridge injects `parent_hwnd`; the UI cannot choose it.
  "credentials/prompt": {
    params: Omit<CredentialsPromptParams, "parent_hwnd">;
    result: CredentialsPromptResult;
  };
  "credentials/delete": { params: CredentialsDeleteParams; result: CredentialsDeleteResult };
  "credentials/status": { params: CredentialsStatusParams; result: CredentialsStatusResult };
  "usage/summary": { params: UsageSummaryParams; result: UsageSummaryResult };
  "settings/get": { params: SettingsGetParams; result: SettingsGetResult };
  "settings/update": { params: SettingsUpdateParams; result: SettingsUpdateResult };
  "agents/list": { params: AgentsListParams; result: AgentsListResult };
  "blob/read": { params: BlobReadParams; result: BlobReadResult };
}

export type Method = keyof MethodTypes;

export async function call<M extends Method>(
  method: M,
  params: MethodTypes[M]["params"],
): Promise<MethodTypes[M]["result"]> {
  try {
    return await invoke<MethodTypes[M]["result"]>("rpc_call", { method, params });
  } catch (error) {
    throw new RpcCallError(toRpcError(error));
  }
}

/** Bridge-only update: the host process disappeared. */
export interface HostDisconnectedNotification {
  update: { type: "host_disconnected" };
}

export type UpdateEnvelope =
  | { method: "session/update"; params: SessionUpdateNotification }
  | { method: "workspace/update"; params: WorkspaceUpdateNotification }
  | {
      method: "host/update";
      params: HostUpdateNotification | HostDisconnectedNotification;
    }
  | { method: "browser/update"; params: BrowserUpdate };

/**
 * Subscribe to host notifications. Returns an unsubscribe function; the bridge
 * keeps the channel alive, so messages received after unsubscribe are ignored.
 */
export function subscribe(onUpdate: (update: UpdateEnvelope) => void): () => void {
  const channel = new Channel<UpdateEnvelope>();
  let active = true;
  channel.onmessage = (update) => {
    if (active) onUpdate(update);
  };
  void invoke("subscribe_updates", { channel }).catch((error: unknown) => {
    console.error("subscribe_updates failed:", toRpcError(error).message);
  });
  return () => {
    active = false;
    channel.onmessage = () => {};
  };
}
