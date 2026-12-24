import { describe, expect, test } from "bun:test";
import { METHODS } from "../../src/generated/methods";
import type { Approval, Item, ServiceStatus } from "../../src/generated/types";
import { MOCK_WORKSPACE_ID, type ScenarioName } from "../../src/mock/index";
import { applyEvents, connect, RpcFailure } from "./harness";

const SCENARIOS: ScenarioName[] = [
  "chat",
  "approval",
  "provider_error",
  "rate_limit",
  "long_task",
  "images",
  "empty",
  "many_sessions",
  "service_down",
  "flaky_connection",
];

const code = (run: () => unknown) => {
  try {
    run();
  } catch (error) {
    if (error instanceof RpcFailure) return error.data.code;
    throw error;
  }
  return "no error";
};

describe("scenarios", () => {
  for (const scenario of SCENARIOS) {
    test(`${scenario}: a turn runs to its end and the events rebuild the snapshot`, async () => {
      const host = await connect({ scenario });
      const session = host.newSession();
      const before = host.send("session.get", { session_id: session });
      const topic = `session:${session}`;
      host.send("event.subscribe", { topics: [{ topic, since: before.watermark }] });
      const turn = host.startTurn(session);
      host.advance(60_000);

      // The approval and flaky scenarios need the screen to act.
      if (scenario === "approval") {
        const [approval] = host.send("approval.list", { session_id: session }).items;
        host.send("approval.decide", { approval_id: (approval as Approval).approval_id, decision: "allow" });
        host.advance(60_000);
      }
      if (scenario === "flaky_connection") {
        expect(host.closed).toHaveLength(1);
        await host.open();
        const last = host.events.at(-1);
        const answer = host.send("event.subscribe", {
          topics: [{ topic, since: { epoch: before.watermark.epoch, seq: last?.seq ?? 0 } }],
        });
        expect(answer.topics[0]?.resync_required).toBe(false);
        host.advance(60_000);
      }

      const after = host.send("session.get", { session_id: session, limit: 200 });
      const expected = scenario === "provider_error" ? "failed" : "completed";
      expect(after.turns[0]?.state).toBe(expected);
      expect(after.session.active_turn_id).toBeUndefined();
      expect(after.items.every((item) => item.complete)).toBe(true);
      const frames = host.events.filter((event) => event.topic === topic);
      const seqs = frames.map((frame) => frame.seq);
      expect(seqs).toEqual(seqs.map((_, index) => before.watermark.seq + index + 1));
      expect(applyEvents(before.items, frames, before.watermark)).toEqual(after.items);
      expect(host.turnStates(turn.turn_id).at(-1)).toBe(expected);
    });
  }

  test("rate_limit retries and then changes the model", async () => {
    const host = await connect({ scenario: "rate_limit" });
    const session = host.newSession();
    host.send("event.subscribe", { topics: [{ topic: `session:${session}` }] });
    host.startTurn(session);
    host.advance(60_000);
    const types = host.events.map((event) => event.type);
    expect(types).toContain("routing.decided");
    expect(host.send("session.get", { session_id: session }).turns[0]?.model_ref.provider_id).toBe("nvidia");
  });

  test("service_down fails one service and brings it back", async () => {
    const host = await connect({ scenario: "service_down" });
    host.send("event.subscribe", { topics: [{ topic: "system" }] });
    host.startTurn(host.newSession());
    host.advance(60_000);
    const states = host.events
      .filter((event) => event.type === "service.changed")
      .map((event) => (event.data as ServiceStatus).state);
    expect(states).toEqual(["failed", "restarting", "ready"]);
  });

  test("images are stored as blobs that can be read back", async () => {
    const host = await connect({ scenario: "images" });
    const session = host.newSession();
    host.send("turn.start", {
      session_id: session,
      content: [{ type: "image", media_type: "image/png", source: { kind: "inline", base64: "aGVsbG8=" } }],
    });
    const item = host.send("session.get", { session_id: session }).items[0] as Item;
    const block = item.body.type === "user_message" ? item.body.content[0] : undefined;
    if (block?.type !== "image" || block.source.kind !== "blob") throw new Error("not a blob");
    const first = host.send("blob.read", { blob_id: block.source.blob_id, max_bytes: 3 });
    const rest = host.send("blob.read", { blob_id: block.source.blob_id, offset: first.next_offset ?? 0 });
    expect(atob(first.data) + atob(rest.data)).toBe("hello");
    expect(rest.next_offset).toBeUndefined();
  });
});

describe("contract", () => {
  test("handshake lists the methods that have a handler", async () => {
    const host = await connect();
    const result = host.send("system.handshake", { api_version: 4, client: { name: "t", version: "1" } });
    const groupA = Object.entries(METHODS).flatMap(([name, spec]) => (spec.group === "A" ? [name] : []));
    // Other groups are listed as their handlers arrive; group A is complete.
    expect(result.methods).toEqual(expect.arrayContaining(groupA));
    for (const method of result.methods) expect(METHODS).toHaveProperty([method]);
    // Company screens are not served by the mock yet.
    expect(code(() => host.send("company.start" as "system.health", {}))).toBe("unsupported");
    expect(code(() => host.send("toString" as "system.health", {}))).toBe("unsupported");
    expect(code(() => host.send("system.handshake", { api_version: 3, client: { name: "t", version: "1" } }))).toBe(
      "version_mismatch",
    );
  });

  test("every connection must shake hands before anything else", async () => {
    const host = await connect();
    host.control.disconnect();
    await host.open(false);
    expect(code(() => host.send("system.health", {}))).toBe("invalid_state");
    const old = { api_version: 3, client: { name: "t", version: "1" } };
    expect(code(() => host.send("system.handshake", old))).toBe("version_mismatch");
    expect(code(() => host.send("system.health", {}))).toBe("invalid_state");
    host.send("system.handshake", { ...old, api_version: 4 });
    expect(host.send("system.health", {})).toEqual({});
  });

  test("a request_id belongs to one call, and its error is remembered too", async () => {
    const host = await connect({ scenario: "empty" });
    const missing = { session_id: "ses_x", title: "a" };
    expect(code(() => host.send("session.rename", missing, "one"))).toBe("not_found");
    expect(code(() => host.send("session.rename", { title: "a", session_id: "ses_x" }, "one"))).toBe("not_found");
    expect(code(() => host.send("session.rename", { ...missing, title: "b" }, "one"))).toBe("invalid_params");
    expect(code(() => host.send("session.delete", { session_id: "ses_x" }, "one"))).toBe("invalid_params");

    host.control.failNext("session.create", "timeout");
    const params = { workspace_id: MOCK_WORKSPACE_ID, model_ref: { provider_id: "a", model_id: "b" } };
    expect(code(() => host.send("session.create", params, "two"))).toBe("timeout");
    expect(host.send("session.create", params, "two").session.workspace_id).toBe(MOCK_WORKSPACE_ID);
  });

  test("the watermark of a subscription is where its events continue from", async () => {
    const host = await connect();
    const session = host.newSession();
    const topic = `session:${session}`;
    const { watermark } = host.send("session.get", { session_id: session });
    host.send("session.rename", { session_id: session, title: "mới" });
    const resumed = host.send("event.subscribe", { topics: [{ topic, since: watermark }] });
    expect(resumed.topics[0]?.watermark).toEqual(watermark);
    host.advance(0);
    expect(host.events[0]?.seq).toBe(watermark.seq + 1);
    const fresh = host.send("event.subscribe", { topics: [{ topic }] });
    expect(fresh.topics[0]?.watermark.seq).toBe(watermark.seq + 1);
    for (const bad of ["session", "session:", "approval:x", "nope"]) {
      expect(code(() => host.send("event.subscribe", { topics: [{ topic: bad }] }))).toBe("invalid_params");
    }
  });

  test("a repeated request_id does not create a second session", async () => {
    const host = await connect({ scenario: "empty" });
    const params = { workspace_id: MOCK_WORKSPACE_ID, model_ref: { provider_id: "a", model_id: "b" } };
    const first = host.send("session.create", params, "same");
    const second = host.send("session.create", params, "same");
    expect(second).toEqual(first);
    expect(host.send("session.list", { workspace_id: MOCK_WORKSPACE_ID }).items).toHaveLength(1);
  });

  test("renaming is announced on both topics", async () => {
    const host = await connect();
    const session = host.newSession();
    host.send("event.subscribe", { topics: [{ topic: "sessions" }, { topic: `session:${session}` }] });
    host.send("session.rename", { session_id: session, title: "Tên mới" });
    host.advance(0);
    expect(host.events.map((event) => `${event.topic} ${event.type}`)).toEqual([
      `session:${session} session.updated`,
      "sessions session.updated",
    ]);
  });

  test("10.000 sessions page without repeats or gaps", async () => {
    const host = await connect({ scenario: "many_sessions" });
    const seen = new Set<string>();
    let cursor: string | undefined;
    let total = 0;
    do {
      const page = host.send("session.list", {
        workspace_id: MOCK_WORKSPACE_ID,
        limit: 200,
        ...(cursor !== undefined && { cursor }),
      });
      for (const session of page.items) seen.add(session.session_id);
      total += page.items.length;
      cursor = page.next_cursor;
    } while (cursor !== undefined);
    expect(total).toBe(10_000);
    expect(seen.size).toBe(10_000);
  });

  test("history, approvals and jobs page without repeats or gaps", async () => {
    const host = await connect({ scenario: "long_task" });
    const session = host.newSession();
    host.startTurn(session);
    host.advance(60_000);
    const whole = host.send("session.get", { session_id: session, limit: 200 }).items;
    let cursor: string | undefined;
    let pieces: Item[] = [];
    do {
      const page = host.send("session.get", { session_id: session, limit: 3, ...(cursor !== undefined && { cursor }) });
      pieces = [...page.items, ...pieces];
      cursor = page.next_cursor;
    } while (cursor !== undefined);
    expect(pieces).toEqual(whole);

    const jobs = [1, 2, 3].map(() => host.send("session.compact", { session_id: session }).job_id);
    const first = host.send("job.list", { limit: 2 });
    const second = host.send("job.list", { limit: 2, cursor: first.next_cursor as string });
    expect([...first.items, ...second.items].map((job) => job.job_id).sort()).toEqual(jobs.sort());
    expect(host.send("approval.list", { limit: 1 }).next_cursor).toBeUndefined();
  });

  test("jobs finish, or stop when cancelled", async () => {
    const host = await connect();
    const session = host.newSession();
    const job_id = host.send("session.compact", { session_id: session }).job_id;
    host.send("event.subscribe", { topics: [{ topic: `job:${job_id}` }] });
    host.advance(10_000);
    expect(host.send("job.get", { job_id }).state).toBe("succeeded");
    expect(code(() => host.send("job.cancel", { job_id }))).toBe("job_not_cancellable");
    const other = host.send("session.compact", { session_id: session }).job_id;
    host.send("job.cancel", { job_id: other });
    host.advance(10_000);
    expect(host.send("job.get", { job_id: other }).state).toBe("cancelled");
  });

  test("cancel stops at once and takes the pending approval with it", async () => {
    const host = await connect({ scenario: "approval" });
    const session = host.newSession();
    const turn = host.startTurn(session);
    host.advance(10_000);
    expect(code(() => host.startTurn(session))).toBe("workspace_busy");
    const [approval] = host.send("approval.list", { session_id: session }).items;
    host.send("turn.cancel", { session_id: session, turn_id: turn.turn_id });
    const items = host.send("session.get", { session_id: session }).items;
    expect(items.every((item) => item.complete)).toBe(true);
    expect(host.send("approval.list", { session_id: session }).items[0]?.state).toBe("cancelled");
    expect(
      code(() =>
        host.send("approval.decide", { approval_id: (approval as Approval).approval_id, decision: "allow" }),
      ),
    ).toBe("approval_expired");
    expect(host.send("session.get", { session_id: session }).turns[0]?.state).toBe("cancelled");
  });

  test("a denied call does not run, and an unanswered one expires", async () => {
    for (const answer of ["deny", "none"] as const) {
      const host = await connect({ scenario: "approval" });
      const session = host.newSession();
      host.startTurn(session);
      host.advance(10_000);
      const approval = host.send("approval.list", { session_id: session }).items[0] as Approval;
      if (answer === "deny") host.send("approval.decide", { approval_id: approval.approval_id, decision: "deny" });
      host.advance(700_000);
      const state = host.send("approval.list", { session_id: session }).items[0]?.state;
      expect(state).toBe(answer === "deny" ? "denied" : "expired");
      const snapshot = host.send("session.get", { session_id: session });
      expect(snapshot.items.some((item) => item.body.type === "tool_call" && item.body.status === "denied")).toBe(true);
      expect(snapshot.turns[0]?.state).toBe("completed");
    }
  });

  test("an approval answer comment joins the session history", async () => {
    const host = await connect({ scenario: "approval" });
    const session = host.newSession();
    host.startTurn(session);
    host.advance(10_000);
    const approval = host.send("approval.list", { session_id: session }).items[0] as Approval;
    host.send("approval.decide", {
      approval_id: approval.approval_id,
      decision: "allow",
      comment: "Kiểm tra lại thư mục đích nhé",
    });
    host.advance(10_000);
    const snapshot = host.send("session.get", { session_id: session });
    expect(
      snapshot.items.some(
        (item) =>
          item.body.type === "user_message" &&
          item.body.content.some(
            (block) => block.type === "text" && block.text === "Kiểm tra lại thư mục đích nhé",
          ),
      ),
    ).toBe(true);
    expect(snapshot.turns[0]?.state).toBe("completed");
  });

  test("a snapshot taken during a turn plus the later events gives the final history", async () => {
    for (const at of [1, 700, 2500, 4500, 7000]) {
      const host = await connect({ scenario: "long_task" });
      const session = host.newSession();
      host.send("event.subscribe", { topics: [{ topic: `session:${session}` }] });
      host.startTurn(session);
      host.advance(at);
      const middle = host.send("session.get", { session_id: session, limit: 200 });
      host.advance(60_000);
      const end = host.send("session.get", { session_id: session, limit: 200 });
      expect(applyEvents(middle.items, host.events, middle.watermark)).toEqual(end.items);
    }
  });

  test("a client that reconnects in the middle of a turn misses nothing", async () => {
    const host = await connect();
    const session = host.newSession();
    const topic = `session:${session}`;
    const before = host.send("session.get", { session_id: session });
    host.send("event.subscribe", { topics: [{ topic }] });
    host.startTurn(session);
    host.advance(500);
    host.control.disconnect();
    const seen = host.events.at(-1)?.seq ?? 0;
    host.advance(500);
    await host.open();
    host.send("event.subscribe", { topics: [{ topic, since: { epoch: before.watermark.epoch, seq: seen } }] });
    host.advance(60_000);
    const seqs = host.events.map((event) => event.seq);
    expect(seqs).toEqual(seqs.map((_, index) => index + 1));
    expect(applyEvents([], host.events, before.watermark)).toEqual(
      host.send("session.get", { session_id: session }).items,
    );
  });

  test("steering changes the answer; after the end it is refused", async () => {
    const host = await connect();
    const session = host.newSession();
    const turn = host.startTurn(session);
    host.advance(500);
    const steer = { session_id: session, turn_id: turn.turn_id, content: [{ type: "text" as const, text: "chỉ xem lint" }] };
    expect(host.send("turn.steer", steer).accepted).toBe(true);
    host.advance(60_000);
    const texts = host.send("session.get", { session_id: session }).items.map((item) => JSON.stringify(item.body));
    expect(texts.some((text) => text.includes("đổi hướng") && text.includes("chỉ xem lint"))).toBe(true);
    expect(host.send("turn.steer", steer).accepted).toBe(false);
  });

  test("a restart changes the epoch, interrupts the turn and resume continues it", async () => {
    const host = await connect();
    const session = host.newSession();
    const turn = host.startTurn(session);
    host.advance(500);
    const { watermark } = host.send("session.get", { session_id: session });
    host.control.restart();
    await host.open();
    const answer = host.send("event.subscribe", { topics: [{ topic: `session:${session}`, since: watermark }] });
    expect(answer.topics[0]?.resync_required).toBe(true);
    expect(answer.topics[0]?.watermark.epoch).not.toBe(watermark.epoch);
    expect(host.send("session.get", { session_id: session }).turns[0]?.state).toBe("interrupted");
    host.send("session.resume", { session_id: session, turn_id: turn.turn_id });
    host.advance(60_000);
    expect(host.send("session.get", { session_id: session }).turns[0]?.state).toBe("completed");
  });

  test("events pushed out of the buffer ask for a new snapshot", async () => {
    const host = await connect({ eventBuffer: 3 });
    const session = host.newSession();
    const { watermark } = host.send("session.get", { session_id: session });
    host.startTurn(session);
    host.advance(60_000);
    const answer = host.send("event.subscribe", { topics: [{ topic: `session:${session}`, since: watermark }] });
    expect(answer.topics[0]?.resync_required).toBe(true);
    expect(host.events).toHaveLength(0);
  });

  test("failNext fails one call without doing it; latency delays answers", async () => {
    const host = await connect({ scenario: "empty" });
    host.control.failNext("session.create", "service_unavailable");
    expect(code(() => host.newSession())).toBe("service_unavailable");
    expect(host.send("session.list", { workspace_id: MOCK_WORKSPACE_ID }).items).toHaveLength(0);
    host.newSession();
    host.control.setLatency(100);
    expect(() => host.send("system.health", {})).toThrow("no answer");
  });

  test("the same seed gives the same events", async () => {
    const run = async () => {
      const host = await connect({ seed: 7 });
      const session = host.newSession();
      host.send("event.subscribe", { topics: [{ topic: `session:${session}` }] });
      host.startTurn(session);
      host.advance(60_000);
      return host.events;
    };
    expect(await run()).toEqual(await run());
  });

  test("without advance the clock follows real time", async () => {
    const { mockTransport } = await import("../../src/mock/index");
    const { transport } = mockTransport({ speed: 100 });
    const answered = Promise.withResolvers<unknown>();
    const connection = await transport.open({
      onMessage: (message) => {
        if ("id" in message && message.id === 1) answered.resolve(message);
      },
      onClose: () => {},
    });
    connection.send({
      jsonrpc: "2.0",
      id: 0,
      method: "system.handshake",
      params: { api_version: 4, client: { name: "t", version: "1" } },
    });
    connection.send({ jsonrpc: "2.0", id: 1, method: "system.health", params: {} });
    expect(await answered.promise).toEqual({ jsonrpc: "2.0", id: 1, result: {} });
    connection.close();
  });
});
