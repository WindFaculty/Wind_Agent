import { expect, test } from "bun:test";
import { liveOf } from "@/shared/api/live";
import { setup } from "@/shared/api/mock-session";
import { changeSetting, machineApps, settingLive } from ".";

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

test("apps in a virtual machine are switched without touching its other settings", async () => {
  const { client, settle, setting } = await open();
  const own = { ...setting().vm, ram_mib: 6_144, processors: 3, data_root: "E:\\may-ao" };
  await settle(changeSetting(client, () => ({ vm: own })));

  await settle(changeSetting(client, machineApps(!own.gui)));
  expect((await settle(client.setting.get())).setting.vm).toEqual({ ...own, gui: !own.gui });
  expect(setting().vm.gui).toBe(!own.gui);
});

test("a switch the host did not save goes back", async () => {
  const { client, control, settle, setting } = await open();
  const { gui } = setting().vm;
  control.failNext("setting.update", "internal");

  const problem = await settle(changeSetting(client, machineApps(!gui)).catch((error: unknown) => error));
  expect(problem).toMatchObject({ code: "internal" });
  expect(setting().vm.gui).toBe(gui);
  expect((await settle(client.setting.get())).setting.vm.gui).toBe(gui);
});
