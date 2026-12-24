import { mkdir, mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "bun:test";

import { createClient } from "../../../src";
import { devTransport } from "../../../src/transports/dev";
import { MODEL_IDS, PROVIDER_ID } from "./model";
import { devTarget, spawnHost, stop, writeProfile } from "./open";

/** Files of the version before `data-v4`, with content no database accepts. */
const OLD_FILES = [
  "index/windagent.sqlite",
  "usage/budgets.sqlite",
  "usage/schedules.sqlite",
  "sessions/2026/ses_cu.jsonl",
  "store/objects/ab/abcdef",
  "journal/ws_cu/journal.jsonl",
  "audit/audit.jsonl",
];

/** The host starts empty beside the data of an earlier version and never touches it. */
export function oldDataTest(binary: string): void {
  test(
    "host mở được khi còn dữ liệu của phiên bản cũ và không động vào nó",
    async () => {
      const root = await mkdtemp(join(tmpdir(), "wa-old-data-"));
      const profile = join(root, "profile");
      const workspace = join(root, "workspace");
      try {
        await mkdir(workspace);
        await writeProfile(profile, "http://127.0.0.1:1");
        const content = (file: string) => `dữ liệu cũ của ${file}`;
        for (const file of OLD_FILES) await Bun.write(join(profile, file), content(file));

        const host = spawnHost(binary, profile, ["--dev-api", "0"]);
        try {
          const api = createClient(devTransport(await devTarget(host)));
          try {
            await api.connect({ client: { name: "old-data", version: "1" } });
            expect((await api.workspace.list({})).items).toEqual([]);
            const { workspace_id } = await api.workspace.open({ path: workspace });
            const model_ref = { provider_id: PROVIDER_ID, model_id: MODEL_IDS[0] };
            const { session } = await api.session.create({ workspace_id, model_ref });
            const listed = await api.session.list({ workspace_id });
            expect(listed.items.map((item) => item.session_id)).toEqual([session.session_id]);
          } finally {
            api.close();
          }
        } finally {
          await stop(host);
        }

        for (const file of OLD_FILES) expect(await Bun.file(join(profile, file)).text()).toBe(content(file));
        // Nothing new appears beside the old files either.
        expect(await readdir(join(profile, "usage"))).toEqual(["budgets.sqlite", "schedules.sqlite"]);
        expect(await readdir(join(profile, "index"))).toEqual(["windagent.sqlite"]);
        const data = await readdir(join(profile, "data-v4"));
        for (const file of ["session.db", "work.db", "library.db", "gateway.db"]) expect(data).toContain(file);
      } finally {
        await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
      }
    },
    60_000,
  );
}
