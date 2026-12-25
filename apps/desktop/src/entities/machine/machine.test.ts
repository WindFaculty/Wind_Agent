import { expect, test } from "bun:test";
import type { VmActivity } from "@/shared/api";
import { Live, type LiveState } from "@/shared/api/live";
import { setup } from "@/shared/api/mock-session";
import { applyActivityEvent, HOST_ID, isRunning, outputOf, screenOwners, SHARED_ID } from "./model";
import { activityLive, machinesLive, metricsLive } from "./queries";

const VM = "Máy ảo 1";
const data = <S>(live: { store: { getState(): LiveState<S> } }): S => {
  const state = live.store.getState();
  if (state.status !== "ready") throw new Error(`live is ${state.status}`);
  return state.data;
};

test("activity runs from oldest to newest and grows while watched", async () => {
  const { client, run } = await setup("long_task");
  const live = new Live(client, activityLive, VM, () => {});
  live.retain();
  await run(300);
  const before = data(live).length;
  await run(7000);
  const list = data(live);
  expect(list.length).toBeGreaterThan(before);
  expect(list.map((entry) => entry.at_ms)).toEqual(list.map((entry) => entry.at_ms).toSorted((a, b) => a - b));
});

test("stopping a command settles its line", async () => {
  const { client, run, settle } = await setup("long_task");
  const live = new Live(client, activityLive, VM, () => {});
  live.retain();
  await run(300);
  const command = data(live).find(isRunning)!;
  await settle(client.vm.exec.cancel({ vm_id: VM, exec_id: command.exec_id! }));
  await run(200);
  expect(data(live).find((entry) => entry.activity_id === command.activity_id)!.ok).toBe(false);
});

test("an unrelated event keeps the same list", () => {
  const list: VmActivity[] = [];
  expect(applyActivityEvent(list, { type: "vm.measured", data: { at_ms: 1 } })).toBe(list);
});

test("machines follow being created and turned off", async () => {
  const { client, run, settle } = await setup("long_task");
  const live = new Live(client, machinesLive, null, () => {});
  live.retain();
  await run(300);
  await settle(client.vm.create({ name: "Máy ảo 3", vcpus: 2, memory_mib: 4096, disk_gib: 32 }));
  await settle(client.vm.stop({ vm_id: VM }));
  await run(200);
  const states = Object.fromEntries(data(live).machines.map((machine) => [machine.vm_id, machine.state]));
  expect(states).toMatchObject({ [VM]: "stopped", "Máy ảo 3": "stopped" });
});

test("measurements keep coming and stay bounded", async () => {
  const { client, run } = await setup("long_task");
  const live = new Live(client, metricsLive, VM, () => {});
  live.retain();
  await run(300);
  const first = data(live).at(-1)!.at_ms;
  await run(5000);
  expect(data(live).at(-1)!.at_ms).toBeGreaterThan(first);
  expect(data(live).length).toBeLessThanOrEqual(90);
});

test("the shared machine names who worked in it, the most recent first", () => {
  const entry = (at_ms: number, session_id: string, worker?: string): VmActivity => ({
    activity_id: `${at_ms}`,
    at_ms,
    kind: "command",
    summary: "",
    session_id,
    ...(worker !== undefined && { worker }),
  });
  const list = [entry(1, "a", "Sửa lỗi"), entry(2, "b"), entry(3, "a", "Sửa lỗi giao diện")];
  expect(screenOwners(list)).toEqual([
    { sessionId: "a", name: "Sửa lỗi giao diện" },
    { sessionId: "b", name: "Phiên chưa đặt tên" },
  ]);
});

test("the output of a command is read where the host keeps it", () => {
  const entry: VmActivity = { activity_id: "1", at_ms: 1, kind: "command", summary: "ls", session_id: "s", tool_call_id: "c", ok: true };
  expect(outputOf(SHARED_ID, entry)).toEqual({ vmId: "s", execId: "c" });
  expect(outputOf(VM, { ...entry, exec_id: "e" })).toEqual({ vmId: VM, execId: "e" });
  expect(outputOf(HOST_ID, entry)).toBeUndefined();
  expect(outputOf(SHARED_ID, { ...entry, kind: "click" })).toBeUndefined();
});
