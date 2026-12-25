import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "bun:test";

import { type Client, createClient, isApiError } from "../../../src";
import type { ServiceStatus } from "../../../src/generated/types";
import { devTransport } from "../../../src/transports/dev";
import { devTarget, makeWorkspace, spawnHost, stop, writeProfile } from "./open";

const WAIT_MS = 20_000;

/** Process ids of a program that the host started. */
export async function children(host: number, program: string): Promise<number[]> {
  const query = `Get-CimInstance Win32_Process -Filter "ParentProcessId = ${host} AND Name = '${program}.exe'" | ForEach-Object ProcessId`;
  const run = Bun.spawn(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", query], {
    stdout: "pipe",
    windowsHide: true,
  });
  const output = await new Response(run.stdout).text();
  return output.split(/\s+/).filter(Boolean).map(Number);
}

export async function until<T>(what: string, look: () => Promise<T | undefined>): Promise<T> {
  const end = Date.now() + WAIT_MS;
  for (;;) {
    const found = await look();
    if (found !== undefined) return found;
    if (Date.now() > end) throw new Error(`quá ${WAIT_MS} ms: ${what}`);
    await Bun.sleep(50);
  }
}

/** The graph answers, though the service may still be starting again. */
const graphReady = (api: Client, workspace_id: string) =>
  until("đồ thị mã sẵn sàng", async () => {
    try {
      const status = await api.code.graph.status({ workspace_id });
      return status.state === "ready" && status.snapshot > 0 ? status : undefined;
    } catch (error) {
      expectUnavailable(error);
      return undefined;
    }
  });

function expectUnavailable(error: unknown): void {
  if (!isApiError(error)) throw error;
  expect(error.code).toBe("service_unavailable");
  expect(error.retryable).toBe(true);
  expect(error.details?.service).toBe("code");
}

/** A service may die at any time: the host lives on and the service comes back. */
export function serviceTests(binary: string): void {
  desktopTest(binary);
  test(
    "giết service code lúc rảnh và lúc bận: host vẫn trả lời, đồ thị dựng lại",
    async () => {
      const root = await mkdtemp(join(tmpdir(), "wa-services-"));
      const profile = join(root, "profile");
      try {
        await writeProfile(profile, "http://127.0.0.1:1");
        const workspace = await makeWorkspace(root);
        const host = spawnHost(binary, profile, ["--dev-api", "0"]);
        try {
          const api = createClient(devTransport(await devTarget(host)));
          try {
            await api.connect({ client: { name: "services", version: "1" } });
            const { status, watermark } = await api.system.status({});
            expect(status.services.find((service) => service.name === "code")?.state).toBe("ready");
            const seen: ServiceStatus[] = [];
            await api.event.subscribe(
              [{ topic: "system", since: watermark }],
              (event) => {
                if (event.type === "service.changed" && event.data.name === "code") seen.push(event.data);
              },
              { onResync: async () => (await api.system.status({})).watermark },
            );

            const { workspace_id } = await api.workspace.open({ path: workspace });
            await graphReady(api, workspace_id);
            const running = await children(host.pid, "windagent-code-service");
            expect(running).toHaveLength(1);

            // Idle.
            process.kill(running[0]!);
            await until("báo service đang khởi động lại", async () =>
              seen.find((service) => service.state === "restarting"),
            );
            expect(seen.find((service) => service.state === "restarting")?.reason).toBeTruthy();
            await api.system.health({});
            await graphReady(api, workspace_id);
            await until("báo service sẵn sàng", async () =>
              seen.at(-1)?.state === "ready" ? true : undefined,
            );
            const again = await children(host.pid, "windagent-code-service");
            expect(again).toHaveLength(1);
            expect(again).not.toEqual(running);

            // Busy.
            let asking = true;
            let refused = 0;
            const callers = Array.from({ length: 8 }, async () => {
              while (asking) {
                try {
                  await api.code.graph.search({ workspace_id, query: "answer" });
                } catch (error) {
                  expectUnavailable(error);
                  refused += 1;
                  await Bun.sleep(20);
                }
              }
            });
            await Bun.sleep(200);
            process.kill(again[0]!);
            for (let i = 0; i < 20; i += 1) {
              const started = performance.now();
              await api.system.health({});
              expect(performance.now() - started).toBeLessThan(1_000);
              await Bun.sleep(25);
            }
            await graphReady(api, workspace_id);
            asking = false;
            await Promise.all(callers);
            expect(refused).toBeGreaterThan(0);
            const { hits } = await api.code.graph.search({ workspace_id, query: "answer" });
            expect(hits.length).toBeGreaterThan(0);
          } finally {
            api.close();
          }
        } finally {
          await stop(host);
        }
        await until("service dừng theo host", async () =>
          (await children(host.pid, "windagent-code-service")).length === 0 ? true : undefined,
        );
      } finally {
        await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
      }
    },
    90_000,
  );
  test(
    "giết Gateway lúc rảnh: host vẫn trả lời và service nạp lại cài đặt",
    async () => {
      const root = await mkdtemp(join(tmpdir(), "wa-gateway-service-"));
      try {
        const profile = join(root, "profile");
        await writeProfile(profile, "http://127.0.0.1:1");
        const host = spawnHost(binary, profile, ["--dev-api", "0"]);
        try {
          const api = createClient(devTransport(await devTarget(host)));
          try {
            await api.connect({ client: { name: "gateway-restart", version: "1" } });
            const { status, watermark } = await api.system.status({});
            expect(status.services.find((service) => service.name === "gateway")?.state).toBe("ready");
            const enabled = async () => (await api.provider.list({})).items
              .find((provider) => provider.provider_id === "mock")?.enabled;
            expect(await enabled()).toBe(true);
            await api.provider.enabled.set({ provider_id: "mock", enabled: false });
            expect(await enabled()).toBe(false);
            const seen: ServiceStatus[] = [];
            await api.event.subscribe(
              [{ topic: "system", since: watermark }],
              (event) => {
                if (event.type === "service.changed" && event.data.name === "gateway") seen.push(event.data);
              },
              { onResync: async () => (await api.system.status({})).watermark },
            );
            const running = await children(host.pid, "windagent-gateway-service");
            expect(running).toHaveLength(1);
            process.kill(running[0]!);
            await until("Gateway báo đang khởi động lại", async () =>
              seen.find((service) => service.state === "restarting" && service.reason),
            );
            await api.system.health({});
            await until("Gateway báo sẵn sàng sau khởi động lại", async () =>
              seen.at(-1)?.state === "ready" ? true : undefined,
            );
            const again = await children(host.pid, "windagent-gateway-service");
            expect(again).toHaveLength(1);
            expect(again).not.toEqual(running);
            expect(await enabled()).toBe(false);
            await api.provider.enabled.set({ provider_id: "mock", enabled: true });
            expect(await enabled()).toBe(true);
          } finally {
            api.close();
          }
        } finally {
          await stop(host);
        }
        await until("Gateway dừng theo host", async () =>
          (await children(host.pid, "windagent-gateway-service")).length === 0 ? true : undefined,
        );
      } finally {
        await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
      }
    },
    90_000,
  );
}

/** No browser is opened here: a window would reach the person's screen. */
function desktopTest(binary: string): void {
  test(
    "giết service desktop lúc rảnh và lúc bận: host vẫn trả lời, lần gọi sau chạy lại",
    async () => {
      const root = await mkdtemp(join(tmpdir(), "wa-desktop-"));
      const profile = join(root, "profile");
      const service = "windagent-desktop-service";
      try {
        await writeProfile(profile, "http://127.0.0.1:1");
        const host = spawnHost(binary, profile, ["--dev-api", "0"]);
        try {
          const api = createClient(devTransport(await devTarget(host)));
          try {
            await api.connect({ client: { name: "services", version: "1" } });
            const state = async () =>
              (await api.system.status({})).status.services.find((found) => found.name === "desktop")?.state;
            // Stopped, as one started on demand is until it is needed.
            expect(await state()).toBe("ready");
            expect(await children(host.pid, service)).toHaveLength(0);
            const first = await api.browser.status({});
            const running = await children(host.pid, service);
            expect(running).toHaveLength(1);

            // Idle.
            process.kill(running[0]!);
            await api.system.health({});
            const again = await until("service desktop chạy lại", async () => {
              const status = await desktopStatus(api);
              if (!status) return undefined;
              expect(status.installed).toBe(first.installed);
              const found = await children(host.pid, service);
              return found.length === 1 && found[0] !== running[0] ? found[0] : undefined;
            });

            // Busy.
            let asking = true;
            let unavailable = 0;
            const callers = Array.from({ length: 8 }, async () => {
              while (asking) {
                if (!(await desktopStatus(api))) unavailable += 1;
              }
            });
            try {
              await Bun.sleep(200);
              process.kill(again);
              for (let i = 0; i < 20; i += 1) {
                const started = performance.now();
                await api.system.health({});
                expect(performance.now() - started).toBeLessThan(1_000);
                await Bun.sleep(25);
              }
              await until("service desktop chạy lại", async () => {
                const found = await children(host.pid, service);
                return found.length === 1 && found[0] !== again ? true : undefined;
              });
              expect(unavailable).toBeGreaterThan(0);
            } finally {
              asking = false;
              await Promise.all(callers);
            }
          } finally {
            api.close();
          }
        } finally {
          await stop(host);
        }
        await until("service dừng theo host", async () =>
          (await children(host.pid, service)).length === 0 ? true : undefined,
        );
      } finally {
        await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
      }
    },
    90_000,
  );
}

async function desktopStatus(api: Client) {
  try {
    return await api.browser.status({});
  } catch (error) {
    if (!isApiError(error)) throw error;
    expect(error.code).toBe("service_unavailable");
    expect(error.details?.service).toBe("desktop");
    return undefined;
  }
}
