import { createClient, setPreviewOpener, type Client } from "@/shared/api";
import { setAudioDevices, silence } from "@/shared/audio/devices";
import { setHostTime } from "@/shared/lib/clock";
import { mockTransport, type ScenarioName } from "@/shared/api/mock";
import { mockPreview } from "@/shared/api/mock-preview";

/** Opens the host in memory. `?kich-ban=approval` picks what it plays. */
export async function connect(): Promise<Client> {
  const scenario = new URLSearchParams(location.search).get("kich-ban") as ScenarioName | null;
  // Where the clock of the mock host starts.
  setHostTime(Date.UTC(2026, 11, 24, 2));
  setPreviewOpener(mockPreview);
  setAudioDevices(silence);
  const { transport } = mockTransport({ scenario: scenario ?? "long_task" });
  const client = createClient(transport);
  await client.connect({ client: { name: "desktop", version: "0.1.0" } });
  return client;
}
