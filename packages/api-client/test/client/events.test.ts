import { describe, expect, test } from "bun:test";

import type { Empty, SkillInstallPreview, Watermark } from "../../src";
import { setup, tick, until } from "./fake";

const wm = (seq: number, epoch = "a"): Watermark => ({ epoch, seq });

async function subscribed(since?: Watermark, onResync: () => Promise<Watermark> | Watermark = () => wm(0)) {
  const context = await setup();
  const seen: number[] = [];
  const resyncs: string[] = [];
  const opening = context.api.event.subscribe(
    [{ topic: "approval", ...(since && { since }) }],
    (event) => seen.push(event.seq),
    {
      onResync: (topic) => {
        resyncs.push(topic);
        return onResync();
      },
    },
  );
  const request = await context.host.next("event.subscribe");
  return { ...context, seen, resyncs, opening, request };
}

describe("events", () => {
  test("delivers events that arrive before the subscribe response", async () => {
    const { api, host, seen, resyncs, opening, request } = await subscribed(wm(3));
    expect(request.params).toEqual({ topics: [{ topic: "approval", since: wm(3) }] });
    host.event("approval", 4);
    host.event("approval", 5);
    host.accept(request, 5);
    await opening;
    host.event("approval", 5);
    host.event("approval", 6);
    expect(seen).toEqual([4, 5, 6]);
    expect(resyncs).toEqual([]);
    api.close();
  });

  test("without since, starts at the first event, even before the response", async () => {
    const { api, host, seen, resyncs, opening, request } = await subscribed();
    host.event("approval", 8);
    host.accept(request, 7);
    await opening;
    host.event("approval", 9);
    expect(seen).toEqual([8, 9]);
    expect(resyncs).toEqual([]);
    api.close();
  });

  test("a gap reloads the snapshot; events of the meantime are kept and filtered", async () => {
    let finish: (watermark: Watermark) => void = () => undefined;
    const { api, host, seen, resyncs, opening, request } = await subscribed(
      wm(0),
      () => new Promise<Watermark>((resolve) => (finish = resolve)),
    );
    host.accept(request, 0);
    await opening;
    host.event("approval", 1);
    host.event("approval", 3);
    host.event("approval", 4);
    host.event("approval", 5);
    expect(seen).toEqual([1]);
    expect(resyncs).toEqual(["approval"]);
    finish(wm(3));
    const again = await host.next("event.subscribe", 1);
    expect(again.params).toEqual({ topics: [{ topic: "approval", since: wm(3) }] });
    // The replay comes after the live events it precedes, and repeats them.
    host.event("approval", 4);
    host.event("approval", 5);
    host.event("approval", 6);
    host.accept(again, 6);
    host.event("approval", 7);
    expect(seen).toEqual([1, 4, 5, 6, 7]);
    expect(resyncs).toHaveLength(1);
    api.close();
  });

  test("resync_required reloads the snapshot", async () => {
    const { api, host, seen, resyncs, opening, request } = await subscribed(wm(1), () => wm(20));
    host.accept(request, 20, "a", true);
    await opening;
    const again = await host.next("event.subscribe", 1);
    expect(again.params).toEqual({ topics: [{ topic: "approval", since: wm(20) }] });
    host.accept(again, 20);
    host.event("approval", 21);
    expect(seen).toEqual([21]);
    expect(resyncs).toEqual(["approval"]);
    api.close();
  });

  test("a failing reload is tried again, and a final failure ends the subscription", async () => {
    let attempts = 0;
    const errors: unknown[] = [];
    const { api, host, seen, opening, request } = await subscribed(wm(0), () => {
      attempts += 1;
      if (attempts === 1) throw new Error("snapshot failed");
      return wm(5);
    });
    const logged = console.error;
    console.error = (error: unknown) => errors.push(error);
    try {
      host.accept(request, 0);
      await opening;
      host.event("approval", 5);
      const again = await host.next("event.subscribe", 1);
      expect(attempts).toBe(2);
      host.refuse(again, "not_found");
      host.reply(await host.next("event.unsubscribe"));
      host.event("approval", 6);
      expect(seen).toEqual([]);
      expect(errors).toHaveLength(1);
    } finally {
      console.error = logged;
    }
    api.close();
  });

  test("resumes from the last position after reconnecting", async () => {
    const { api, host, transport, seen, resyncs, opening, request } = await subscribed(wm(0));
    host.accept(request, 0);
    await opening;
    host.event("approval", 1);
    host.event("approval", 2);
    host.drop();
    const again = await transport.handshake(1);
    const resubscribe = await again.next("event.subscribe");
    expect(resubscribe.params).toEqual({ topics: [{ topic: "approval", since: wm(2) }] });
    expect(resubscribe.request_id).not.toBe(request.request_id ?? "");
    again.event("approval", 3);
    again.accept(resubscribe, 3);
    expect(seen).toEqual([1, 2, 3]);
    expect(resyncs).toEqual([]);
    api.close();
  });

  test.each([
    ["in the response", false],
    ["on an event before it", true],
  ])("a new epoch after reconnecting, seen %s, reloads once", async (_name, eventFirst) => {
    const { api, host, transport, seen, resyncs, opening, request } = await subscribed(
      wm(0),
      () => wm(10, "b"),
    );
    host.accept(request, 0);
    await opening;
    host.event("approval", 1);
    host.drop();
    const again = await transport.handshake(1);
    const resubscribe = await again.next("event.subscribe");
    if (eventFirst) again.event("approval", 10, "b");
    again.accept(resubscribe, 10, "b");
    const reload = await again.next("event.subscribe", 1);
    expect(reload.params).toEqual({ topics: [{ topic: "approval", since: wm(10, "b") }] });
    again.accept(reload, 10, "b");
    again.event("approval", 11, "b");
    expect(seen).toEqual([1, 11]);
    expect(resyncs).toHaveLength(1);
    api.close();
  });

  test("a connection lost while subscribing is retried", async () => {
    const { api, transport, host, seen, opening } = await subscribed(wm(4));
    host.drop();
    const again = await transport.handshake(1);
    const request = await again.next("event.subscribe");
    expect(request.params).toEqual({ topics: [{ topic: "approval", since: wm(4) }] });
    again.accept(request, 4);
    await opening;
    again.event("approval", 5);
    await tick(5);
    expect(again.calls("event.subscribe")).toHaveLength(1);
    expect(seen).toEqual([5]);
    api.close();
  });

  test("two subscriptions share a topic; the last close unsubscribes", async () => {
    const { api, host, seen, opening, request } = await subscribed();
    const other: number[] = [];
    const second = api.event.subscribe([{ topic: "approval" }], (event) => other.push(event.seq), {
      onResync: () => wm(0),
    });
    await tick();
    expect(host.calls("event.subscribe")).toHaveLength(1);
    host.accept(request, 0);
    const [a, b] = await Promise.all([opening, second]);
    host.event("approval", 1);
    await a.close();
    await a.close();
    host.event("approval", 2);
    expect(seen).toEqual([1]);
    expect(other).toEqual([1, 2]);
    expect(host.calls("event.unsubscribe")).toHaveLength(0);
    const closing = b.close();
    const unsubscribe = await host.next("event.unsubscribe");
    expect(unsubscribe.params).toEqual({ topics: ["approval"] });
    host.reply(unsubscribe);
    await closing;
    host.event("approval", 3);
    expect(other).toEqual([1, 2]);
    api.close();
  });

  test("a subscription that joins behind the topic reloads alone", async () => {
    const { api, host, seen, resyncs, opening, request } = await subscribed(wm(0));
    host.accept(request, 0);
    await opening;
    host.event("approval", 1);
    host.event("approval", 2);
    const late: number[] = [];
    let reloads = 0;
    const second = api.event.subscribe(
      [{ topic: "approval", since: wm(1) }],
      (event) => late.push(event.seq),
      {
        onResync: () => {
          reloads += 1;
          return wm(2);
        },
      },
    );
    await second;
    const again = await host.next("event.subscribe", 1);
    host.accept(again, 2);
    host.event("approval", 3);
    expect(seen).toEqual([1, 2, 3]);
    expect(late).toEqual([3]);
    expect(reloads).toBe(1);
    expect(resyncs).toEqual([]);
    api.close();
  });

  test("a handler that throws does not stop the client", async () => {
    const errors: unknown[] = [];
    const { api, host } = await setup({ onHandlerError: (error) => errors.push(error) });
    const seen: number[] = [];
    const opening = api.event.subscribe(
      [{ topic: "approval" }, { topic: "system" }],
      (event) => {
        seen.push(event.seq);
        throw new Error("boom");
      },
      { onResync: () => wm(0) },
    );
    host.accept(await host.next("event.subscribe"), 0);
    await opening;
    host.event("approval", 1);
    host.event("system", 1);
    host.event("approval", 2);
    expect(seen).toEqual([1, 1, 2]);
    expect(errors).toHaveLength(3);
    api.close();
  });

  test("a refused subscribe rejects and leaves nothing behind", async () => {
    const { api, host, opening, request } = await subscribed();
    host.refuse(request, "not_found");
    await expect(opening).rejects.toMatchObject({ code: "not_found" });
    const second = api.event.subscribe([{ topic: "approval" }], () => undefined, {
      onResync: () => wm(0),
    });
    host.accept(await host.next("event.subscribe", 1));
    await second;
    api.close();
  });

  test("close while subscribing and while reloading", async () => {
    let reloading = false;
    const { api, host, opening, request } = await subscribed(wm(0), () => {
      reloading = true;
      return new Promise<Watermark>(() => undefined);
    });
    host.event("approval", 9);
    await until(() => reloading);
    const answer = opening.catch((error: unknown) => error);
    api.close();
    expect(await answer).toMatchObject({ code: "cancelled" });
    host.accept(request);
    expect(host.calls("event.subscribe")).toHaveLength(1);
  });
});

describe("job.wait", () => {
  const job = (state: string, extra: object = {}) => ({
    job_id: "j",
    method: "model.refresh",
    title: "t",
    created_ms: 1,
    state,
    ...extra,
  });

  async function waiting(options: { signal?: AbortSignal } = {}) {
    const context = await setup();
    const progress: number[] = [];
    const result = context.api.job.wait("j", {
      ...options,
      onProgress: (p) => progress.push(p.done),
    });
    result.catch(() => undefined);
    const subscribe = await context.host.next("event.subscribe");
    expect(subscribe.params).toEqual({ topics: [{ topic: "job:j" }] });
    return { ...context, progress, result, subscribe };
  }

  test("follows the topic and returns the result", async () => {
    const { api, host, progress, result, subscribe } = await waiting();
    host.accept(subscribe);
    host.reply(await host.next("job.get"), job("running", { progress: { done: 1 } }));
    await tick();
    host.event("job:j", 1, "a", "job.updated", job("running", { progress: { done: 2 } }));
    host.event("job:j", 2, "a", "job.updated", job("succeeded", { result: { n: 3 } }));
    expect(await result).toEqual({ n: 3 });
    expect(progress).toEqual([1, 2]);
    host.reply(await host.next("event.unsubscribe"));
    api.close();
  });

  test("sees a job that ended before the subscription", async () => {
    const { api, host, result, subscribe } = await waiting();
    host.accept(subscribe);
    host.reply(
      await host.next("job.get"),
      job("failed", {
        error: { code: "download_failed", message: "Tải hỏng.", retryable: true },
      }),
    );
    await expect(result).rejects.toMatchObject({ code: "download_failed" });
    api.close();
  });

  test("reads the job again after a gap and after a reconnect", async () => {
    const { api, host, transport, result, subscribe } = await waiting();
    host.accept(subscribe);
    host.reply(await host.next("job.get"), job("running"));
    host.event("job:j", 1, "a", "job.updated", job("running"));
    host.event("job:j", 5, "a", "job.updated", job("running"));
    host.accept(await host.next("event.subscribe", 1), 5);
    host.reply(await host.next("job.get", 1), job("running"));
    await tick();
    host.drop();
    const again = await transport.handshake(1);
    again.accept(await again.next("event.subscribe"), 5);
    again.reply(await again.next("job.get"), job("cancelled"));
    await expect(result).rejects.toMatchObject({ code: "cancelled" });
    api.close();
  });

  test("stops on abort and on close", async () => {
    const abort = new AbortController();
    const first = await waiting({ signal: abort.signal });
    abort.abort();
    await expect(first.result).rejects.toMatchObject({ code: "cancelled" });
    first.api.close();

    const second = await waiting();
    second.api.close();
    await expect(second.result).rejects.toMatchObject({ code: expect.any(String) });
  });

  test("a job method returns a handle that waits with its declared result type", async () => {
    const { api, host } = await setup();
    const started = api.skill.install.start({ source_url: "https://example.com/skill.git" });
    host.reply(await host.next("skill.install.start"), { job_id: "j2" });
    const handle = await started;
    expect(handle.job_id).toBe("j2");

    const result = handle.wait();
    result.catch(() => undefined);
    const subscribe = await host.next("event.subscribe");
    expect(subscribe.params).toEqual({ topics: [{ topic: "job:j2" }] });
    host.accept(subscribe);
    host.reply(
      await host.next("job.get"),
      job("succeeded", {
        result: {
          staging_id: "stg_1",
          name: "skill",
          description: "Mô tả",
          existing: false,
          files: [],
        },
      }),
    );
    const typed: SkillInstallPreview = await result;
    expect(typed.staging_id).toBe("stg_1");
    const empty = api.session.compact({ session_id: "s" });
    host.reply(await host.next("session.compact"), { job_id: "j3" });
    const emptyHandle = await empty;
    const done = emptyHandle.wait();
    done.catch(() => undefined);
    host.accept(await host.next("event.subscribe", 1));
    host.reply(await host.next("job.get", 1), job("succeeded", { result: {} }));
    const nothing: Empty = await done;
    expect(nothing).toEqual({});
    api.close();
  });
});
