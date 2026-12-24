import { expect, test } from "bun:test";
import type { OrchestrationWorkerState } from "@/shared/api";
import { Live, type LiveState } from "@/shared/api/live";
import { MOCK_WORKSPACE_ID } from "@/shared/api/mock";
import { setup } from "@/shared/api/mock-session";
import { OWN_RUNNER, allJobs, controls, pickJob, planSteps } from "./model";
import { logLive, runLive } from "./queries";

const data = <S>(live: { store: { getState(): LiveState<S> } }): S => {
  const state = live.store.getState();
  if (state.status !== "ready") throw new Error(`live is ${state.status}`);
  return state.data;
};

async function openPlan() {
  const host = await setup("long_task");
  const { items } = await host.settle(host.client.orchestration.run.list({ workspace_id: MOCK_WORKSPACE_ID }));
  const runId = items[0]!.run_id;
  const live = new Live(host.client, runLive, runId, () => {});
  live.retain();
  await host.run(300);
  return { ...host, runId, live, jobs: () => allJobs(planSteps(data(live))) };
}

test("a plan reads as steps with their work, and says what each waits for", async () => {
  const { live, jobs } = await openPlan();
  const steps = planSteps(data(live));
  expect(steps.map((step) => step.jobs.length)).toEqual([1, 3, 1, 1]);
  expect(steps.map((step) => step.waitsFor)).toEqual([[], [], [2], [3]]);
  expect(pickJob(jobs())?.worker?.state).toBe("waiting_user");
});

test("a step without parts is work itself", async () => {
  const { live } = await openPlan();
  const view = data(live);
  const alone = view.tasks.filter((task) => task.parent_id === undefined).slice(0, 1);
  expect(planSteps({ ...view, tasks: alone })[0]!.jobs.map((job) => job.task)).toEqual(alone);
});

test("a step made of parts reads its state off the work", async () => {
  const { live } = await openPlan();
  const view = data(live);
  const parent = view.tasks.find((task) => view.tasks.some((other) => other.parent_id === task.task_id))!;
  const { started_ms: _, ...idle } = parent;
  const withParts = (state: OrchestrationWorkerState, done = false) => ({
    ...view,
    // What the real host sends: the parent itself never starts.
    tasks: view.tasks.map((task) =>
      task.task_id === parent.task_id
        ? { ...idle, state: "ready" as const, workers: [] }
        : task.parent_id === parent.task_id
          ? {
              ...task,
              state: done ? ("completed" as const) : ("running" as const),
              started_ms: 5,
              workers: task.workers.map((worker) => ({ ...worker, state })),
            }
          : task,
    ),
  });
  const step = (changed: ReturnType<typeof withParts>) =>
    planSteps(changed).find(({ task }) => task.task_id === parent.task_id)!;
  expect(step(withParts("running"))).toMatchObject({ state: "running", started_ms: 5 });
  expect(step(withParts("waiting_user")).state).toBe("asked");
  expect(step(withParts("failed")).state).toBe("failed");
  expect(step(withParts("succeeded", true)).state).toBe("done");
});

test("work handed over stays in place and shows the new attempt", async () => {
  const { client, live, jobs, run, runId, settle } = await openPlan();
  const before = jobs().find((job) => job.worker?.state === "running")!;
  await settle(
    client.orchestration.worker.reassign({ worker_id: before.worker!.worker_id, place: { type: "host" } }),
  );
  await run(6000);
  const after = jobs().find((job) => job.task.task_id === before.task.task_id)!;
  expect(after.attempts).toBe(2);
  expect(after.worker!.worker_id).not.toBe(before.worker!.worker_id);
  expect(after.worker!.place).toEqual({ type: "host" });

  live.stop();
  const { watermark: _, ...fresh } = await settle(client.orchestration.run.get({ run_id: runId }));
  expect(data(live)).toEqual(fresh);
});

test("a worker's log follows that worker only", async () => {
  const { client, jobs, run, runId, settle } = await openPlan();
  const running = jobs().filter((job) => job.worker?.state === "running");
  const one = running.find((job) => job.worker?.runner === OWN_RUNNER);
  const two = running.find((job) => job !== one);
  const workerId = one!.worker!.worker_id;
  const log = new Live(client, logLive, { runId, workerId }, () => {});
  log.retain();
  await run(300);
  const count = data(log).entries.length;
  await settle(client.orchestration.worker.stop({ worker_id: two!.worker!.worker_id }));
  await settle(client.orchestration.worker.pause({ worker_id: workerId }));
  await run(300);
  const added = data(log).entries.slice(count);
  expect(added.filter((entry) => entry.text === "Bạn tạm dừng")).toHaveLength(1);
  expect(added.map((entry) => entry.text)).not.toContain("Bạn đã dừng");
});

test("offered controls are the ones the host accepts", async () => {
  const states: OrchestrationWorkerState[] = ["starting", "running", "waiting_user", "succeeded"];
  for (const state of states) {
    const { client, jobs, run, settle } = await openPlan();
    for (let i = 0; i < 100 && !jobs().some((job) => job.worker?.state === state); i++) {
      const busy = jobs().find((job) => job.worker?.state === "running");
      if (state === "starting" && busy) await settle(client.orchestration.worker.reassign({ worker_id: busy.worker!.worker_id }));
      await run(200);
    }
    const worker = jobs().find((job) => job.worker?.state === state)!.worker!;
    const { worker_id } = worker;
    const accepted = (command: Promise<unknown>) => settle(command.then(() => true, () => false));
    const can = controls({ ...worker, runner: OWN_RUNNER });
    // Refused commands change nothing, so the accepted ones go last.
    if (!can.resume) expect(await accepted(client.orchestration.worker.resume({ worker_id }))).toBe(false);
    if (!can.pause) expect(await accepted(client.orchestration.worker.pause({ worker_id }))).toBe(false);
    expect(await accepted(client.orchestration.worker.stop({ worker_id }))).toBe(can.stop);
    if (can.stop) expect(await accepted(client.orchestration.worker.retry({ worker_id }))).toBe(true);
  }
});

test("only Wind Agent's own runner can be paused", () => {
  expect(controls({ state: "running", runner: OWN_RUNNER }).pause).toBe(true);
  expect(controls({ state: "running", runner: "codex" })).toMatchObject({ pause: false, stop: true, reassign: true });
});

test("a worker finishes its step before it is paused, and the pause can be taken back until then", async () => {
  const { client, jobs, run, settle } = await openPlan();
  const id = jobs().find((job) => job.worker?.state === "running" && job.worker.runner === OWN_RUNNER)!.worker!.worker_id;
  const own = () => jobs().find((job) => job.worker?.worker_id === id)!.worker!;
  await settle(client.orchestration.worker.pause({ worker_id: id }));
  await run(100);
  expect(own().state).toBe("pausing");
  expect(controls(own())).toMatchObject({ pause: false, resume: true, stop: true });
  await run(6000);
  expect(own().state).toBe("paused");
});
