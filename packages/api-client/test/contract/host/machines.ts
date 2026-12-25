import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "bun:test";

import { type Client, createClient } from "../../../src";
import { devTransport } from "../../../src/transports/dev";
import { devTarget, spawnHost, stop, writeProfile } from "./open";
import { children, until } from "./services";

const SERVICE = "windagent-vm-service";

const alive = (pid: number): boolean => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

/** Reaches the machine service without starting a machine. */
const ask = (api: Client) => api.vm.orphan.list({});

/** Runs `use` against a host on this profile. */
async function withHost<T>(
  binary: string,
  profile: string,
  use: (api: Client, host: ReturnType<typeof spawnHost>) => Promise<T>,
): Promise<T> {
  const host = spawnHost(binary, profile, ["--dev-api", "0"]);
  try {
    const api = createClient(devTransport(await devTarget(host)));
    try {
      await api.connect({ client: { name: "machines", version: "1" } });
      return await use(api, host);
    } finally {
      api.close();
    }
  } finally {
    await stop(host);
  }
}

/** No machine is started: that needs a hypervisor and the machine package. */
export function machineServiceTest(binary: string): void {
  test(
    "service vm: chết thì chạy lại, sống qua một lần host chết, dừng theo host khi không có máy",
    async () => {
      const root = await mkdtemp(join(tmpdir(), "wa-machines-"));
      const profile = join(root, "profile");
      try {
        await writeProfile(profile, "http://127.0.0.1:1");
        const left = await withHost(binary, profile, async (api, host) => {
          await ask(api);
          const [first, ...more] = await children(host.pid, SERVICE);
          expect(first).toBeDefined();
          expect(more).toHaveLength(0);

          // Idle.
          process.kill(first!);
          await api.system.health({});
          const again = await until("service vm chạy lại", async () => {
            await ask(api).catch(() => undefined);
            const found = (await children(host.pid, SERVICE)).filter((pid) => pid !== first);
            return found.length === 1 ? found[0] : undefined;
          });

          // Busy.
          let asking = true;
          const callers = Array.from({ length: 4 }, async () => {
            while (asking) await ask(api).catch(() => Bun.sleep(20));
          });
          await Bun.sleep(200);
          process.kill(again);
          for (let i = 0; i < 20; i += 1) {
            const started = performance.now();
            await api.system.health({});
            expect(performance.now() - started).toBeLessThan(1_000);
            await Bun.sleep(25);
          }
          const last = await until("service vm chạy lại", async () => {
            const found = (await children(host.pid, SERVICE)).filter((pid) => pid !== again);
            return found.length === 1 ? found[0] : undefined;
          });
          asking = false;
          await Promise.all(callers);
          await ask(api);

          host.kill();
          await host.exited;
          return last;
        });
        expect(alive(left)).toBe(true);

        await withHost(binary, profile, async (api, host) => {
          await ask(api);
          // The next host found the one that was still there.
          expect(alive(left)).toBe(true);
          expect(await children(host.pid, SERVICE)).toHaveLength(0);
        });
        await until("service vm dừng theo host", async () => (alive(left) ? undefined : true));
      } finally {
        await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
      }
    },
    90_000,
  );
}
