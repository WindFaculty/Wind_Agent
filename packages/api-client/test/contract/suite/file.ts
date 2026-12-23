/** Shared contract scenarios for `file.*`. */
import { expect } from "bun:test";

import type { WorkspaceEvent } from "../../../src";
import { failure, type Scenario, watch } from "../suite";

const CREATED = "contract-note.txt";

export const fileScenarios: Scenario[] = [
  {
    name: "file: cây, đọc theo dòng, ghi, tìm và xem trước",
    needs: [
      "file.list",
      "file.read",
      "file.write",
      "file.search",
      "file.find",
      "file.preview.open",
      "blob.read",
    ],
    async run({ api, host }) {
      const workspace_id = host.workspaceId;
      const tree = await api.file.list({ workspace_id, path: "", depth: 3 });
      const paths = tree.items.map((entry) => entry.path);
      for (const expected of [".env", "README.md", "src"]) {
        expect(paths).toContain(expected);
      }
      expect(tree.items.find((entry) => entry.path === ".env")?.is_secret).toBe(true);
      expect(tree.items.find((entry) => entry.path === "src")?.kind).toBe("directory");
      expect(tree.next_cursor).toBeUndefined();

      // Pages follow the cursor without skipping or repeating a path.
      const paged: string[] = [];
      let cursor: string | undefined;
      for (;;) {
        const page = await api.file.list({
          workspace_id,
          path: "",
          depth: 3,
          limit: 2,
          ...(cursor !== undefined && { cursor }),
        });
        expect(page.items.length).toBeLessThanOrEqual(2);
        paged.push(...page.items.map((entry) => entry.path));
        if (page.next_cursor === undefined) break;
        cursor = page.next_cursor;
      }
      expect(paged.length).toBe(paths.length);
      expect(new Set(paged).size).toBe(paths.length);
      expect([...paged].sort()).toEqual([...paths].sort());

      const topic = `workspace:${workspace_id}` as const;
      const events = await watch<WorkspaceEvent>(
        api,
        topic,
        tree.watermark,
        async () => (await api.file.list({ workspace_id, path: "", depth: 1 })).watermark,
      );

      const created = await api.file.write({
        workspace_id,
        path: CREATED,
        expected_version: { sha256: "", size: 0, mtime_ms: 0 },
        content: "alpha\nbeta\ngamma\n",
      });
      expect(created.change_id.length).toBeGreaterThan(0);
      expect(created.version.sha256).toHaveLength(64);
      await events.wait(
        (event) =>
          event.type === "files.changed" &&
          event.data.source === "user" &&
          !event.data.external &&
          event.data.paths.includes(CREATED),
        "files.changed của tệp mới",
      );

      const read = await api.file.read({ workspace_id, path: CREATED });
      expect(read.content).toBe("alpha\nbeta\ngamma\n");
      expect(read.version.sha256).toBe(created.version.sha256);
      expect(read.encoding).toBe("utf8");
      expect(read.eol).toBe("lf");
      expect(read.has_bom).toBe(false);
      expect(read.total_lines).toBe(3);
      expect(read.truncated).toBe(false);
      expect(read.watermark.epoch.length).toBeGreaterThan(0);

      const middle = await api.file.read({
        workspace_id,
        path: CREATED,
        range: { start_line: 2, end_line: 2 },
      });
      expect(middle.content).toBe("beta\n");
      expect(middle.total_lines).toBe(3);
      expect(middle.truncated).toBe(true);

      const changed = await api.file.write({
        workspace_id,
        path: CREATED,
        expected_version: read.version,
        content: "alpha\nbeta changed\ngamma\n",
      });
      expect(changed.change_id).not.toBe(created.change_id);
      expect(changed.version.sha256).not.toBe(read.version.sha256);
      await events.wait(
        (event) =>
          event.type === "files.changed" &&
          event.data.source === "user" &&
          !event.data.external &&
          event.data.paths.includes(CREATED),
        "files.changed lần hai",
      );
      const reread = await api.file.read({ workspace_id, path: CREATED });
      expect(reread.content).toBe("alpha\nbeta changed\ngamma\n");
      expect(reread.version.sha256).toBe(changed.version.sha256);

      const stale = await failure(
        () =>
          api.file.write({
            workspace_id,
            path: CREATED,
            expected_version: read.version,
            content: "old base\n",
          }),
        "conflict",
      );
      expect(stale.details?.path).toBe(CREATED);
      expect(stale.details?.current_version?.sha256).toBe(changed.version.sha256);

      const plain = await api.file.search({ workspace_id, query: "BETA", max_results: 10 });
      const plainHit = plain.items.find((item) => item.path === CREATED);
      expect(plainHit?.line).toBe(2);
      const strict = await api.file.search({
        workspace_id,
        query: "BETA",
        case_sensitive: true,
        max_results: 10,
      });
      expect(strict.items.some((item) => item.path === CREATED)).toBe(false);
      const regex = await api.file.search({
        workspace_id,
        query: "beta\\s+changed",
        regex: true,
        max_results: 10,
      });
      expect(regex.items.find((item) => item.path === CREATED)?.line).toBe(2);
      const badRegex = await failure(
        () => api.file.search({ workspace_id, query: "(", regex: true, max_results: 10 }),
        "invalid_params",
      );
      expect(badRegex.details?.field).toBe("query");
      const emptyQuery = await failure(
        () => api.file.search({ workspace_id, query: "", max_results: 10 }),
        "invalid_params",
      );
      expect(emptyQuery.details?.field).toBe("query");

      const found = await api.file.find({ workspace_id, query: "contract" });
      expect(found.items.some((item) => item.path === CREATED)).toBe(true);

      const preview = await api.file.preview.open({ workspace_id, path: CREATED });
      expect(preview.url.startsWith("http://127.0.0.1:")).toBe(true);
      expect(preview.expires_ms).toBeGreaterThan(0);
      const secretRead = await failure(
        () => api.file.read({ workspace_id, path: ".env" }),
        "secret_file",
      );
      expect(secretRead.code).toBe("secret_file");
      await failure(
        () =>
          api.file.write({
            workspace_id,
            path: ".env",
            expected_version: { sha256: "", size: 0, mtime_ms: 0 },
            content: "x\n",
          }),
        "secret_file",
      );
      await failure(
        () => api.file.preview.open({ workspace_id, path: ".env" }),
        "secret_file",
      );
      await failure(() => api.file.read({ workspace_id, path: "khong/co.txt" }), "not_found");
      const after = await api.file.list({ workspace_id, path: "", depth: 3 });
      expect(after.items.some((entry) => entry.path === CREATED)).toBe(true);
    },
  },
];
