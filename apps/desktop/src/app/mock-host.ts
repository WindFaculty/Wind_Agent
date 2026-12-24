import { setPreviewOpener, type Transport } from "@/shared/api";
import { mockTransport, type ScenarioName } from "@/shared/api/mock";
import { mockPreview } from "@/shared/api/mock-preview";
import { setAudioDevices, silence } from "@/shared/audio/devices";
import { setHostTime } from "@/shared/lib/clock";

/** The host in memory. `?kich-ban=approval` picks what it plays. */
export function mockHost(): Transport {
  const scenario = new URLSearchParams(location.search).get("kich-ban") as ScenarioName | null;
  // Where the clock of the mock host starts.
  setHostTime(Date.UTC(2026, 11, 24, 2));
  setPreviewOpener(mockPreview);
  setAudioDevices(silence);
  return mockTransport({ scenario: scenario ?? "long_task" }).transport;
}
