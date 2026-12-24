import { expect, test } from "bun:test";
import { liveOf } from "@/shared/api/live";
import { setup } from "@/shared/api/mock-session";
import { assistantLive } from ".";

async function open() {
  const session = await setup("chat");
  const live = liveOf(session.client, assistantLive, null);
  live.retain();
  await session.run(300);
  const view = () => {
    const state = live.store.getState();
    if (state.status !== "ready") throw new Error(`live is ${state.status}`);
    return state.data;
  };
  return { ...session, view };
}

test("an answer grows, then becomes one entry of the history", async () => {
  const { client, run, settle, view } = await open();
  const before = view().history.length;
  await settle(client.assistant.text.send({ text: "Hôm nay còn việc gì?" }));
  await run(500);
  expect(view().saying.assistant).toBeTruthy();
  await run(5000);
  expect(view().saying).toEqual({});
  expect(view().history.slice(before).map((entry) => entry.speaker)).toEqual(["user", "assistant"]);
});

test("an answered confirmation goes away", async () => {
  const { client, run, settle, view } = await open();
  const confirm_id = view().status.pending_confirm?.confirm_id ?? "";
  await settle(client.assistant.confirm({ confirm_id, approved: false }));
  await run(300);
  expect(view().status.pending_confirm).toBeUndefined();
});
