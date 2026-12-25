import type { McpServer, McpServerInput } from "@/shared/api";

/** The server as the host takes it back. Stored values stay with the host, which only needs their names. */
export function toInput({ server_id, transport, timeouts }: McpServer, enabled: boolean): McpServerInput {
  return {
    server_id,
    enabled,
    ...(timeouts && { timeouts }),
    transport:
      transport.type === "http"
        ? { ...transport, headers: transport.headers.map(({ name }) => name) }
        : { ...transport, env: transport.env.map(({ name }) => name) },
  };
}

export function isJson(text: string): boolean {
  try {
    JSON.parse(text);
    return true;
  } catch {
    return false;
  }
}
