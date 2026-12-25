import { expect, test } from "bun:test";
import { liveOf } from "@/shared/api/live";
import { setup } from "@/shared/api/mock-session";
import { changeSetting, settingLive } from ".";

async function open() {
  const session = await setup("chat");
  const live = liveOf(session.client, settingLive, null);
  live.retain();
  await session.run(300);
  const setting = () => {
    const state = live.store.getState();
    if (state.status !== "ready") throw new Error(state.status);
    return state.data;
  };
  return { ...session, setting };
}

test("two quick changes are both kept", async () => {
  const { client, settle, setting } = await open();
  const { done, failed } = setting().notification;
  await settle(
    Promise.all([
      changeSetting(client, ({ notification }) => ({ notification: { ...notification, done: !done } })),
      changeSetting(client, ({ notification }) => ({ notification: { ...notification, failed: !failed } })),
    ]),
  );
  expect(setting().notification).toMatchObject({ done: !done, failed: !failed });
  expect((await settle(client.setting.get())).setting.notification).toMatchObject({ done: !done, failed: !failed });
});

test("a change made elsewhere shows up", async () => {
  const { client, run, settle, setting } = await open();
  const { notification, revision } = setting();
  await settle(
    client.setting.update({ notification: { ...notification, done: !notification.done }, expected_revision: revision }),
  );
  await run(300);
  expect(setting().notification.done).toBe(!notification.done);
});
