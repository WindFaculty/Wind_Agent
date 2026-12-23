import { createClient, devTransport, type Client, type DevTransportOptions, type Transport } from "@/shared/api";

/**
 * `VITE_DEV_HOST` holds the line that `windagent-runtime-host --dev-api <port>`
 * prints. Without it the app runs on the host in memory.
 */
async function openTransport(): Promise<Transport> {
  const address: unknown = import.meta.env.DEV ? import.meta.env["VITE_DEV_HOST"] : undefined;
  if (typeof address === "string" && address) return devTransport(JSON.parse(address) as DevTransportOptions);
  return (await import("./mock-host")).mockHost();
}

export async function connect(): Promise<Client> {
  const client = createClient(await openTransport());
  await client.connect({ client: { name: "desktop", version: "0.1.0" } });
  return client;
}
