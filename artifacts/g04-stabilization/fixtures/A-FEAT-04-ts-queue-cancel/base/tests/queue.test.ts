import { test } from "node:test";
import assert from "node:assert";

import { TaskQueue } from "../src/queue.ts";

test("tasks run in FIFO order and return their values", async () => {
  const order: string[] = [];
  const queue = new TaskQueue();
  queue.add("a", async () => {
    order.push("a");
    return "A";
  });
  queue.add("b", async () => {
    order.push("b");
    return "B";
  });
  const results = await queue.runAll();
  assert.deepEqual(order, ["a", "b"]);
  assert.deepEqual(Array.from(results.entries()), [
    ["a", "A"],
    ["b", "B"],
  ]);
});

test("a failing task yields 'failed' and the queue continues", async () => {
  const queue = new TaskQueue();
  queue.add("bad", async () => {
    throw new Error("boom");
  });
  queue.add("good", async () => "ok");
  const results = await queue.runAll();
  assert.deepEqual(Array.from(results.entries()), [
    ["bad", "failed"],
    ["good", "ok"],
  ]);
});

test("cancel before start prevents the task from running", async () => {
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

test("cancel while running aborts the task", async () => {
  const queue = new TaskQueue();
  let started = false;
  queue.add(
    "slow",
    (signal) =>
      new Promise<string>((_resolve, reject) => {
        started = true;
        signal.addEventListener("abort", () => reject(new Error("aborted")));
      }),
  );
  const run = queue.runAll();
  while (!started) {
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  assert.equal(queue.cancel("slow"), true);
  const results = await run;
  assert.equal(results.get("slow"), "cancelled");
});
