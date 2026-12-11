import type {
  McpServerConfig,
  McpServerState,
  McpServerView,
  McpStatusNotification,
  McpTimeouts,
  McpUpsertParams,
  McpVarRef,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { mergeMcpServerView } from "../../state/hostStore";

export interface SecretPair {
  name: string;
  value: string;
}

export interface McpFormDraft {
  id: string;
  transportType: "stdio" | "http";
  command: string;
  argsText: string;
  url: string;
  enabled: boolean;
  existingRefs: McpVarRef[];
  secretRows: SecretPair[];
  // Carried through edits: mcp/upsert replaces the stored config wholesale.
  timeouts?: McpTimeouts;
}

export function blankMcpDraft(): McpFormDraft {
  return {
    id: "",
    transportType: "stdio",
    command: "",
    argsText: "",
    url: "",
    enabled: true,
    existingRefs: [],
    secretRows: [],
  };
}

export function draftFromMcpServer(server: McpServerView): McpFormDraft {
  return {
    id: server.id,
    transportType: server.transport.type,
    command: server.transport.type === "stdio" ? server.transport.command : "",
    argsText: server.transport.type === "stdio" ? (server.transport.args ?? []).join(" ") : "",
    url: server.transport.type === "http" ? server.transport.url : "",
    enabled: server.enabled,
    existingRefs:
      server.transport.type === "stdio"
        ? (server.transport.env ?? [])
        : (server.transport.headers ?? []),
    // Secrets are never echoed back by the host; start empty.
    secretRows: [],
    ...(server.timeouts === undefined ? {} : { timeouts: server.timeouts }),
  };
}

export function buildMcpUpsertParams(draft: McpFormDraft): McpUpsertParams {
  const id = draft.id.trim();
  const secrets: Record<string, string> = {};
  for (const row of draft.secretRows) {
    const key = row.name.trim();
    if (key.length > 0 && row.value.length > 0) {
      secrets[key] = row.value;
    }
  }
  const server: McpServerConfig =
    draft.transportType === "stdio"
      ? {
          id,
          enabled: draft.enabled,
          ...(draft.timeouts === undefined ? {} : { timeouts: draft.timeouts }),
          transport: {
            type: "stdio",
            command: draft.command.trim(),
            args: draft.argsText
              .split(/\s+/)
              .map((part) => part.trim())
              .filter((part) => part.length > 0),
            ...(draft.existingRefs.length > 0 ? { env: draft.existingRefs } : {}),
          },
        }
      : {
          id,
          enabled: draft.enabled,
          ...(draft.timeouts === undefined ? {} : { timeouts: draft.timeouts }),
          transport: {
            type: "http",
            url: draft.url.trim(),
            ...(draft.existingRefs.length > 0 ? { headers: draft.existingRefs } : {}),
          },
        };
  return Object.keys(secrets).length > 0 ? { server, secrets } : { server };
}

export function configFromView(server: McpServerView, enabled = server.enabled): McpServerConfig {
  return {
    id: server.id,
    enabled,
    ...(server.timeouts === undefined ? {} : { timeouts: server.timeouts }),
    transport: server.transport,
  };
}

export function effectiveMcpServers(
  servers: readonly McpServerView[],
  statuses: Record<string, McpStatusNotification>,
): McpServerView[] {
  return servers.map((server) => mergeMcpServerView(server, statuses[server.id]));
}

export function mcpSummaryStatus(
  servers: readonly McpServerView[],
  statuses: Record<string, McpStatusNotification>,
): { state: McpServerState; label: string } | null {
  const merged = effectiveMcpServers(servers, statuses);
  if (merged.length === 0) return null;
  const enabled = merged.filter((server) => server.enabled && server.state !== "disabled");
  if (enabled.length === 0) {
    return { state: "disabled", label: vi.mcp.statusSummary.disabled };
  }
  if (enabled.some((server) => server.state === "needs_auth")) {
    return { state: "needs_auth", label: vi.mcp.statusSummary.needsAuth };
  }
  const failedCount = enabled.filter((server) => server.state === "failed").length;
  if (failedCount > 0) {
    return { state: "failed", label: vi.mcp.statusSummary.failed(failedCount) };
  }
  if (enabled.some((server) => server.state === "starting")) {
    return { state: "starting", label: vi.mcp.statusSummary.starting };
  }
  const readyCount = enabled.filter((server) => server.state === "ready").length;
  if (readyCount === 0) {
    return { state: "stopped", label: vi.mcp.statusSummary.stopped };
  }
  return { state: "ready", label: vi.mcp.statusSummary.ready(readyCount) };
}

export function mcpErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof RpcCallError && error.message.trim().length > 0) {
    return error.message;
  }
  return fallback;
}

export async function listMcpServers(host: Pick<HostClient, "call">): Promise<McpServerView[]> {
  const result = await host.call("mcp/list", {});
  return result.servers;
}

export async function upsertMcpServer(
  host: Pick<HostClient, "call">,
  params: McpUpsertParams,
): Promise<string> {
  const result = await host.call("mcp/upsert", params);
  return result.server_id;
}

export async function removeMcpServer(
  host: Pick<HostClient, "call">,
  serverId: string,
): Promise<void> {
  await host.call("mcp/remove", { server_id: serverId });
}

export async function importMcpConfig(
  host: Pick<HostClient, "call">,
  configJson: string,
): Promise<string[]> {
  const result = await host.call("mcp/import", { config_json: configJson });
  return result.server_ids;
}

export async function restartMcpServer(
  host: Pick<HostClient, "call">,
  serverId: string,
): Promise<McpServerState> {
  const result = await host.call("mcp/restart", { server_id: serverId });
  return result.state;
}

export async function loginMcpServer(
  host: Pick<HostClient, "call">,
  serverId: string,
): Promise<boolean> {
  const result = await host.call("mcp/login", { server_id: serverId });
  return result.started;
}

export async function logoutMcpServer(
  host: Pick<HostClient, "call">,
  serverId: string,
): Promise<void> {
  await host.call("mcp/logout", { server_id: serverId });
}
