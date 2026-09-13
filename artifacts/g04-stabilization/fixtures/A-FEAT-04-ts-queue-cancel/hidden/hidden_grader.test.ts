import { test } from "node:test";
import assert from "node:assert";

import { TaskQueue } from "../src/queue.ts";

async function waitFor(predicate: () => boolean, timeoutMs = 1000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) {
      throw new Error("condition was not reached in time");
    }
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
}

test("cancel before start never invokes the task and returns true", async () => {
  const queue = new TaskQueue();
  let called = false;
  queue.add("never", async () => {
    called = true;
    return "ran";
  });
  assert.equal(queue.cancel("never"), true);
  const results = await queue.runAll();
  assert.equal(called, false);
  assert.equal(results.get("never"), "cancelled");
});

test("cancel while running aborts the signal and reports cancelled", async () => {
  const queue = new TaskQueue();
  let started = false;
  let sawAbort = false;
  queue.add(
    "slow",
    (signal) =>
      new Promise<string>((_resolve, reject) => {
        started = true;
        signal.addEventListener("abort", () => {
          sawAbort = true;
          reject(new Error("aborted"));
        });
      }),
  );
  const run = queue.runAll();
  await waitFor(() => started);
  assert.equal(queue.cancel("slow"), true);
  const results = await run;
  assert.equal(sawAbort, true);
  assert.equal(results.get("slow"), "cancelled");
});

test("cancel after completion returns false and keeps the value", async () => {
  const queue = new TaskQueue();
  queue.add("quick", async () => "done");
  const results = await queue.runAll();
  assert.equal(results.get("quick"), "done");
  assert.equal(queue.cancel("quick"), false);
  assert.equal(results.get("quick"), "done");
});

test("cancel with an unknown id returns false", async () => {
  const queue = new TaskQueue();
  queue.add("a", async () => "A");
  assert.equal(queue.cancel("missing"), false);
  await queue.runAll();
});

test("a pending task can be cancelled while another task is running", async () => {
  const queue = new TaskQueue();
  let release: (() => void) | undefined;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  queue.add("first", async () => {
    await gate;
    return "first-done";
  });
  queue.add("second", async () => "second-done");
  const run = queue.runAll();
  assert.equal(queue.cancel("second"), true);
  release?.();
  const results = await run;
  assert.deepEqual(Array.from(results.entries()), [
    ["first", "first-done"],
    ["second", "cancelled"],
  ]);
});

test("queue keeps FIFO order and continues after failures", async () => {
  const queue = new TaskQueue();
  const order: string[] = [];
  queue.add("a", async () => {
    order.push("a");
    return "A";
  });
  queue.add("b", async () => {
    order.push("b");
    throw new Error("boom");
  });
  queue.add("c", async () => {
    order.push("c");
    return "C";
  });
  const results = await queue.runAll();
  assert.deepEqual(order, ["a", "b", "c"]);
  assert.deepEqual(Array.from(results.entries()), [
    ["a", "A"],
    ["b", "failed"],
    ["c", "C"],
  ]);
});
