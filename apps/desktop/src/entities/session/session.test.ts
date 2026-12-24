import { expect, test } from "bun:test";
import type { Client, SessionView } from "@/shared/api";
import { Live } from "@/shared/api/live";
import { MOCK_WORKSPACE_ID } from "@/shared/api/mock";
import { setup } from "@/shared/api/mock-session";
import { sessionListLive, sessionLive } from "./queries";

const create = (client: Client) =>
  client.session.create({ workspace_id: MOCK_WORKSPACE_ID, model_ref: { provider_id: "auto", model_id: "auto" } });

const shown = (live: { store: { getState(): unknown } }): SessionView => {
  const state = live.store.getState() as { status: string; data: SessionView };
  expect(state.status).toBe("ready");
  return state.data;
};

for (const [name, disturb] of [
  ["nothing goes wrong", () => {}],
  ["the connection drops", (control: { disconnect(): void }) => control.disconnect()],
] as const)
  test(`the live view equals a fresh snapshot when ${name}`, async () => {
    const { client, control, run, settle } = await setup("long_task");
    const { session } = await settle(create(client));
    const live = new Live(client, sessionLive, session.session_id, () => {});
    const release = live.retain();
    await run(200);
    await settle(client.turn.start({ session_id: session.session_id, content: [{ type: "text", text: "Làm đi" }] }));
    await run(1500);
    disturb(control);
    await run(20_000);
    const { watermark: _, ...snapshot } = await settle(client.session.get({ session_id: session.session_id }));
    const { model_call: _call, routing: _routing, ...view } = shown(live);
    expect(view.turns.at(-1)?.state).toBe("completed");
    expect(view).toEqual(snapshot);
    release();
    live.stop();
    client.close();
  });

test("the list follows new conversations and leaves out those of sub-agents", async () => {
  const { client, run, settle } = await setup("long_task");
  const live = new Live(client, sessionListLive, MOCK_WORKSPACE_ID, () => {});
  live.retain();
  await run(200);
  const { session } = await settle(create(client));
  await settle(client.turn.start({ session_id: session.session_id, content: [{ type: "text", text: "Làm đi" }] }));
  await run(20_000);
  const state = live.store.getState();
  if (state.status !== "ready") throw new Error(state.status);
  expect(state.data[0]?.session_id).toBe(session.session_id);
  expect(state.data.some((entry) => entry.parent_session_id !== undefined)).toBe(false);
  live.stop();
  client.close();
});

test("a missing conversation is an error the screen can show", async () => {
  const { client, run } = await setup("chat");
  const live = new Live(client, sessionLive, "ses_missing", () => {});
  live.retain();
  await run(200);
  expect(live.store.getState()).toMatchObject({ status: "error", error: { code: "not_found" } });
  client.close();
});
