import { createClient } from "@windagent/api-client";
import { mockTransport, type ScenarioName } from "@windagent/api-client/mock";

/** Runs virtual time in small steps so that answers and events interleave as they do live. */
export async function setup(scenario: ScenarioName) {
  const { transport, control } = mockTransport({ scenario });
  control.advance(0);
  const run = async (ms: number) => {
    for (let at = 0; at < ms; at += 50) {
      control.advance(50);
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
  };
  const settle = async <T>(work: Promise<T>): Promise<T> => {
    let done = false;
    const watched = work.finally(() => (done = true));
    while (!done) await run(50);
    return watched;
  };
  const client = createClient(transport, { reconnect: { initialMs: 1, maxMs: 5 } });
  await settle(client.connect({ client: { name: "test", version: "1" } }));
  return { client, control, run, settle };
}
