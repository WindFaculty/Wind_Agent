import { expect, test } from "bun:test";
import { Live, type LiveState } from "@/shared/api/live";
import { setup } from "@/shared/api/mock-session";
import { callsLive, lastDays, type CallLog } from ".";

const data = (live: { store: { getState(): LiveState<CallLog> } }): CallLog => {
  const state = live.store.getState();
  if (state.status !== "ready") throw new Error(`live is ${state.status}`);
  return state.data;
};

test("a range covers whole days of this computer", () => {
  const now = new Date(2026, 11, 24, 15, 30).getTime();
  const { from_ms, to_ms } = lastDays(now, 7);
  expect(new Date(from_ms)).toEqual(new Date(2026, 11, 18));
  expect(new Date(to_ms)).toEqual(new Date(2026, 11, 25));
});

test("a new call appears on top, but only in the logs it matches", async () => {
  const { client, run, settle } = await setup("chat");
  const range = lastDays(Date.UTC(2026, 11, 24, 2), 7);
  const watch = (filter: object) => {
    const live = new Live(client, callsLive, { ...range, ...filter }, () => {});
    live.retain();
    return live;
  };
  const [all, failed, gemini] = [watch({}), watch({ ok: false }), watch({ provider_id: "gemini" })];
  await run(300);
  const total = () => ({ all: data(all).total, failed: data(failed).total, gemini: data(gemini).total });
  const before = total();
  await settle(client.provider.test({ provider_id: "nvidia" }));
  await run(300);
  expect(total()).toEqual({ ...before, all: before.all + 1 });
  expect(data(all).calls[0]).toMatchObject({ provider_id: "nvidia", ok: true });
});
