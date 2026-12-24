/**
 * Management scenarios shared by the mock and the real host: a worker the
 * owner stops explains itself in Vietnamese.
 */
import { expect } from "bun:test";

import type { OrchestrationWorker } from "../../../src";
import type { Context, Scenario } from "../suite";

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const workersOf = (snapshot: { tasks: { workers: OrchestrationWorker[] }[] }) =>
  snapshot.tasks.flatMap((task) => task.workers);

async function newestRunningWorker(context: Context) {
  const { api, host } = context;
  const { items } = await api.orchestration.run.list({ workspace_id: host.workspaceId });
  for (const { run_id } of items) {
    const snapshot = await api.orchestration.run.get({ run_id });
    const running = workersOf(snapshot).filter((worker) => worker.state === "running");
    const first = running[0];
    if (first) return { run_id, worker_id: first.worker_id };
  }
  throw new Error("host không có lần điều phối nào có worker đang chạy");
}

export const orchestrationScenarios: Scenario[] = [
  {
    name: "điều phối: dừng worker hiện lý do dễ đọc",
    needs: [
      "orchestration.run.list",
      "orchestration.run.get",
      "orchestration.worker.stop",
      "orchestration.worker.log.list",
    ],
    host: "orchestration",
    async run(context) {
      const { api } = context;
      const { run_id, worker_id } = await newestRunningWorker(context);
      await api.orchestration.worker.stop({ worker_id });
      let stopped: OrchestrationWorker | undefined;
      const deadline = Date.now() + 10_000;
      for (;;) {
        const snapshot = await api.orchestration.run.get({ run_id });
        const worker = workersOf(snapshot).find((entry) => entry.worker_id === worker_id);
        if (worker && worker.state === "stopped") {
          stopped = worker;
          break;
        }
        if (Date.now() > deadline) throw new Error(`worker chưa dừng: ${JSON.stringify(worker)}`);
        await sleep(10);
      }
      expect(stopped.activity).toBe("Bạn đã dừng");
      const log = await api.orchestration.worker.log.list({ worker_id, limit: 50 });
      expect(log.items.at(-1)?.text).toBe("Bạn đã dừng");
    },
  },
];
