import { expect, test } from "bun:test";
import { isApiError, type ChangeSummary } from "@/shared/api";
import { Live, type LiveState } from "@/shared/api/live";
import { MOCK_WORKSPACE_ID } from "@/shared/api/mock";
import { setup } from "@/shared/api/mock-session";
import { fileLive, findByName, folderLive, recentChanges, saveFile } from "./queries";

const ref = (path: string) => ({ workspaceId: MOCK_WORKSPACE_ID, path });
const data = <S>(live: { store: { getState(): LiveState<S> } }): S => {
  const state = live.store.getState();
  if (state.status !== "ready") throw new Error(`live is ${state.status}`);
  return state.data;
};

test("folders come first and only one level is read", async () => {
  const { client, run } = await setup("chat");
  const live = new Live(client, folderLive, ref(""), () => {});
  live.retain();
  await run(300);
  const kinds = data(live).map((entry) => entry.kind);
  expect(kinds.lastIndexOf("directory")).toBeLessThan(kinds.indexOf("file"));
  expect(data(live).every((entry) => !entry.path.includes("/"))).toBe(true);
});

test("a file changed by someone else is read again, and an edit on the old version is refused", async () => {
  const { client, run, settle } = await setup("chat");
  const file = ref("docs/khao-sat.md");
  const live = new Live(client, fileLive, file, () => {});
  live.retain();
  await run(300);
  const old = data(live);
  await settle(
    client.file.write({ workspace_id: MOCK_WORKSPACE_ID, path: file.path, content: "Bản khác", expected_version: old.version }),
  );
  await run(300);
  expect(data(live).content).toBe("Bản khác");

  const refused = await settle(saveFile(client, file, "Bản của tôi", old.version).then(() => undefined, (error: unknown) => error));
  expect(isApiError(refused, "conflict")).toBe(true);
  await run(300);
  expect(data(live).content).toBe("Bản khác");
});

test("a secret file is not opened", async () => {
  const { client, run } = await setup("chat");
  const live = new Live(client, fileLive, ref(".env"), () => {});
  live.retain();
  await run(300);
  expect(live.store.getState()).toMatchObject({ status: "error", error: { code: "secret_file" } });
});

test("finding by name ignores case and skips ignored files", async () => {
  const { client, settle } = await setup("chat");
  const signal = new AbortController().signal;
  expect((await settle(findByName(client, MOCK_WORKSPACE_ID, "RAIL", signal))).found).toEqual(["src/app/Rail.tsx"]);
  expect((await settle(findByName(client, MOCK_WORKSPACE_ID, "bundle", signal))).found).toEqual([]);
});

test("a created file stays new after edits; the user's own changes and old ones are not marked", () => {
  const change = (created_ms: number, path: string, kind: string, source = "agent") =>
    ({ created_ms, source, files: [{ path, kind }] }) as unknown as ChangeSummary;
  const now = 48 * 3_600_000;
  const marks = recentChanges(
    [
      change(now - 1000, "a", "modified"),
      change(now - 2000, "a", "created"),
      change(now - 1000, "b", "modified"),
      change(now - 1000, "c", "modified", "user"),
      change(1, "d", "created"),
      change(now - 1000, "e", "deleted"),
    ],
    now,
  );
  expect(Object.fromEntries(marks)).toEqual({ a: "mới", b: "đã sửa" });
});
