import { describe, expect, test } from "bun:test";

import { applyOrchestrationEvent, orchestrationView } from "../../src";
import type {
  OrchestrationEvent,
  OrchestrationRunGetResult,
  OrchestrationWorker,
} from "../../src/generated/types";
import { connect, RpcFailure } from "./harness";

const code = (run: () => unknown) => {
  try {
    run();
  } catch (error) {
    if (error instanceof RpcFailure) return error.data.code;
    throw error;
  }
  return "no error";
};

async function open() {
  const host = await connect();
  const [run] = host.send("orchestration.run.list", {}).items;
  const run_id = run?.run_id ?? "";
  const topic = `orchestration:${run_id}`;
  const get = () => host.send("orchestration.run.get", { run_id });
  const before = get();
  host.send("event.subscribe", { topics: [{ topic, since: before.watermark }] });
  const events = () =>
    host.events
      .filter((event) => event.topic === topic)
      .map((event) => ({ type: event.type, data: event.data }) as OrchestrationEvent);
  const rebuilt = () => events().reduce(applyOrchestrationEvent, orchestrationView(before));
  const workers = (snapshot: OrchestrationRunGetResult = get()) =>
    snapshot.tasks.flatMap((task) => task.workers);
  const titled = (title: string): OrchestrationWorker => {
    const found = workers().filter((worker) => worker.title === title).at(-1);
    if (!found) throw new Error(title);
    return found;
  };
  const steps = () =>
    get()
      .tasks.filter((task) => !task.parent_id)
      .map((task) => task.state);
  return { host, run_id, before, get, events, rebuilt, workers, titled, steps };
}

const SIDEBAR = "Khung trang và thanh bên";
const CHAT = "Khung chat và giọng nói";
const TREE = "Cây thư mục và khung xem";
const WIRING = "Nối API v4";
const CHECK = "Kiểm tra toàn bộ";

describe("sample plan", () => {
  test("has four steps and six workers, linked from its session", async () => {
    const run = await open();
    expect(run.steps()).toEqual(["completed", "running", "pending", "pending"]);
    expect(run.workers().map((worker) => worker.state)).toEqual([
      "succeeded",
      "running",
      "running",
      "waiting_user",
      "queued",
      "queued",
    ]);
    expect(run.before.run).toMatchObject({ state: "waiting_user", progress: 0.37 });
    const { session } = run.host.send("session.get", {
      session_id: run.before.run.coordinator_session_id,
    });
    expect(session.orchestration_run_id).toBe(run.run_id);
    const overview = run.host.send("overview.get", {}).overview;
    expect(overview.orchestrations[0]).toMatchObject({
      orchestration_run_id: run.run_id,
      workers_running: 2,
      workers_waiting: 1,
      workers_queued: 2,
    });
  });

  test("moves on with the clock and runs to its end once the user answers", async () => {
    const run = await open();
    const calls = run.titled(SIDEBAR).calls;
    run.host.advance(10_000);
    expect(run.titled(SIDEBAR).calls).toBeGreaterThan(calls);
    expect(run.rebuilt()).toEqual(orchestrationView(run.get()));

    run.host.advance(100_000);
    expect(run.titled(CHAT).state).toBe("succeeded");
    expect(run.titled(WIRING).state).toBe("queued");

    const approval_id = run.titled(TREE).approval_id ?? "";
    run.host.send("approval.decide", { approval_id, decision: "allow" });
    expect(run.titled(TREE).state).toBe("running");
    run.host.advance(200_000);
    expect(run.titled(WIRING).state).toBe("succeeded");
    // The last task waits for its gate.
    expect(run.titled(CHECK).state).toBe("queued");
    expect(run.get().run.state).toBe("waiting_user");

    const gate_id = run.get().gates[0]?.gate_id ?? "";
    run.host.send("orchestration.gate.resolve", { gate_id, resolution: "Cả hai" });
    expect(code(() => run.host.send("orchestration.gate.resolve", { gate_id, resolution: "x" })))
      .toBe("invalid_state");
    run.host.advance(200_000);
    expect(run.get().run).toMatchObject({ state: "completed", progress: 1 });
    expect(run.host.send("overview.get", {}).overview.orchestrations).toEqual([]);
    expect(run.rebuilt()).toEqual(orchestrationView(run.get()));
  });

  test("stop, retry and pause change what the clock does", async () => {
    const run = await open();
    const { host } = run;
    const worker_id = run.titled(CHAT).worker_id;
    expect(host.send("orchestration.worker.pause", { worker_id }).state).toBe("pausing");
    expect(code(() => host.send("orchestration.worker.pause", { worker_id }))).toBe("invalid_state");
    host.advance(3_000);
    const paused = run.titled(CHAT);
    expect(paused.state).toBe("paused");
    host.advance(10_000);
    expect(run.titled(CHAT)).toEqual(paused);
    host.send("orchestration.worker.resume", { worker_id });
    host.advance(5_000);
    expect(run.titled(CHAT).calls).toBeGreaterThan(paused.calls);

    expect(code(() => host.send("orchestration.worker.retry", { worker_id }))).toBe("invalid_state");
    host.send("orchestration.worker.stop", { worker_id });
    expect(code(() => host.send("orchestration.worker.stop", { worker_id }))).toBe("invalid_state");
    const next = host.send("orchestration.worker.retry", { worker_id });
    expect(next).toMatchObject({ calls: 0, task_id: paused.task_id });
    expect(code(() => host.send("orchestration.worker.retry", { worker_id }))).toBe("invalid_state");
    host.advance(10_000);
    expect(run.titled(CHAT).state).toBe("running");
    expect(run.rebuilt()).toEqual(orchestrationView(run.get()));
  });

  test("only internal workers can be paused, and a pause can be withdrawn", async () => {
    const run = await open();
    const external = run.titled(SIDEBAR).worker_id;
    expect(code(() => run.host.send("orchestration.worker.pause", { worker_id: external }))).toBe(
      "invalid_state",
    );
    const { worker_id } = run.titled(CHAT);
    run.host.send("orchestration.worker.pause", { worker_id });
    expect(run.host.send("orchestration.worker.resume", { worker_id }).state).toBe("running");
    run.host.advance(5_000);
    expect(run.titled(CHAT).state).toBe("running");
  });

  test("stopping a waiting worker withdraws its approval", async () => {
    const run = await open();
    const { worker_id, approval_id } = run.titled(TREE);
    run.host.send("orchestration.worker.stop", { worker_id });
    expect(run.titled(TREE).approval_id).toBeUndefined();
    const approval = run.host
      .send("approval.list", {})
      .items.find((entry) => entry.approval_id === approval_id);
    expect(approval?.state).toBe("cancelled");
  });

  test("a restart leaves running workers uncertain until they are abandoned", async () => {
    const run = await open();
    const worker_id = run.titled(SIDEBAR).worker_id;
    run.host.control.restart();
    await run.host.open();
    expect(run.titled(SIDEBAR).state).toBe("uncertain");
    run.host.send("orchestration.worker.abandon", { worker_id });
    expect(run.titled(SIDEBAR).state).toBe("abandoned");
  });

  test("logs page backwards, and a question is answered once per reply", async () => {
    const run = await open();
    const worker_id = run.titled(SIDEBAR).worker_id;
    const newest = run.host.send("orchestration.worker.log.list", { worker_id, limit: 3 });
    const older = run.host.send("orchestration.worker.log.list", {
      worker_id,
      limit: 3,
      cursor: newest.next_cursor ?? "",
    });
    expect([...older.items, ...newest.items].map((entry) => entry.text)).toEqual([
      "Nhận việc",
      "Tạo Rail.tsx",
      "Chuyển trang chạy được, 6 test đạt",
      "Bắt đầu thay AppShell.tsx",
    ]);
    expect(older.next_cursor).toBeUndefined();

    const { items } = run.host.send("orchestration.message.list", { run_id: run.run_id });
    const message_id = items[0]?.message_id ?? "";
    const answer = run.host.send("orchestration.message.reply", { message_id, body: "Có" });
    expect(answer).toMatchObject({ kind: "answer", from: "human", thread_id: message_id });
    expect(
      code(() =>
        run.host.send("orchestration.message.reply", { message_id: answer.message_id, body: "x" }),
      ),
    ).toBe("invalid_state");
    expect(run.events().at(-1)?.type).toBe("message.added");
  });

  test("runner.list names the runners reassign takes and follows settings", async () => {
    const run = await open();
    const { host } = run;
    const list = () => host.send("orchestration.runner.list", {}).items;
    expect(list()).toEqual([
      { runner: "internal", name: "Agent nội bộ", available: true },
      { runner: "codex", name: "Codex", available: true },
      { runner: "claude_code", name: "Claude Code", available: true },
      { runner: "acp:agy", name: "agy", available: true },
      { runner: "acp:opencode", name: "opencode", available: true },
    ]);

    const current = host.send("setting.get", {}).setting;
    host.send("setting.update", {
      orchestration: { ...current.orchestration, external_workers_enabled: false },
    });
    const off = list();
    expect(off[0]).toEqual({ runner: "internal", name: "Agent nội bộ", available: true });
    for (const item of off.slice(1)) {
      expect(item.available).toBe(false);
      expect(item.reason).toBe("Trình chạy ngoài đang bị tắt trong cài đặt.");
    }

    host.send("setting.update", {
      orchestration: current.orchestration,
      external_agents: {
        items: [
          { agent: "codex", enabled: false },
          { agent: "opencode", enabled: false },
        ],
      },
    });
    const byRunner = new Map(list().map((item) => [item.runner, item]));
    expect(byRunner.get("internal")?.available).toBe(true);
    expect(byRunner.get("codex")).toMatchObject({ available: false, reason: "Đang bị tắt trong cài đặt." });
    expect(byRunner.get("claude_code")).toEqual({ runner: "claude_code", name: "Claude Code", available: true });
    expect(byRunner.get("acp:agy")?.available).toBe(true);
    expect(byRunner.get("acp:opencode")).toMatchObject({
      available: false,
      reason: "Đang bị tắt trong cài đặt.",
    });
    for (const item of list()) {
      if (item.available) expect(item.reason).toBeUndefined();
      expect(item.runner).toMatch(/^(internal|codex|claude_code|acp:.+)$/);
    }
  });
});
