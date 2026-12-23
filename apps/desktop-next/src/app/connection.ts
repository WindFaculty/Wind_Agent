import { createClient, type Client } from "@/shared/api";
import { setHostTime } from "@/shared/lib/clock";
import { MOCK_WORKSPACE_ID, mockTransport, type ScenarioName } from "@/shared/api/mock";

export interface Connection {
  client: Client;
  /** Fixed until the API lists workspaces. */
  workspaceId: string;
}

/** Opens the host in memory. `?kich-ban=approval` picks what it plays. */
export async function connect(): Promise<Connection> {
  const scenario = new URLSearchParams(location.search).get("kich-ban") as ScenarioName | null;
  // Where the clock of the mock host starts.
  setHostTime(Date.UTC(2026, 11, 24, 2));
  const { transport } = mockTransport({ scenario: scenario ?? "long_task" });
  const client = createClient(transport);
  await client.connect({ client: { name: "desktop", version: "0.1.0" } });
  return { client, workspaceId: MOCK_WORKSPACE_ID };
}
