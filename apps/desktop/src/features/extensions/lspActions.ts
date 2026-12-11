import type {
  LspInstallResult,
  LspLanguage,
  LspServerState,
  LspStatusNotification,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { lspKey } from "../../state/hostStore";

export interface LspTargetInfo {
  serverId: string;
  version?: string;
  profileSubdir?: string;
  canDownload: boolean;
}

export const LSP_TARGETS: Record<LspLanguage, LspTargetInfo> = {
  typescript: {
    serverId: "typescript-language-server",
    version: "5.1.3",
    profileSubdir: "lsp/typescript-language-server/5.1.3/",
    canDownload: true,
  },
  python: {
    serverId: "pyright",
    version: "1.1.403",
    profileSubdir: "lsp/pyright/1.1.403/",
    canDownload: true,
  },
  rust: {
    serverId: "rust-analyzer",
    canDownload: false,
  },
};

export function latestLspForWorkspace(
  statuses: Record<string, LspStatusNotification>,
  lastByWorkspace: Record<string, LspLanguage>,
  workspaceId: string,
): LspStatusNotification | undefined {
  const lastLang = lastByWorkspace[workspaceId];
  if (lastLang) {
    const match = statuses[lspKey(workspaceId, lastLang)];
    if (match) return match;
  }
  return Object.values(statuses).find((entry) => entry.workspace_id === workspaceId);
}

export function pendingMissingLsp(
  statuses: Record<string, LspStatusNotification>,
  dismissed: Record<string, boolean>,
  workspaceId: string,
): LspStatusNotification | undefined {
  return Object.values(statuses).find(
    (entry) =>
      entry.workspace_id === workspaceId &&
      entry.state === "missing" &&
      !dismissed[lspKey(workspaceId, entry.language)],
  );
}

export function lspStatusLabel(
  language: LspLanguage,
  state: LspServerState,
  installing: boolean,
): string {
  const shortLang = vi.lsp.shortLanguages[language];
  const stateText = installing ? vi.lsp.states.installing : vi.lsp.states[state];
  return vi.lsp.statusSegment(shortLang, stateText);
}

export function lspErrorMessage(error: unknown): string {
  if (error instanceof RpcCallError && error.message.trim().length > 0) {
    return error.message;
  }
  return vi.lsp.installFailed;
}

export async function installLspServer(
  host: Pick<HostClient, "call">,
  language: LspLanguage,
): Promise<LspInstallResult> {
  return host.call("lsp/install", { language });
}
