import { describe, expect, jest, test } from "bun:test";

import { ApiError, createClient, isApiError, type ClientStatus } from "../../src";
import { FakeTransport, HOST, setup, tick, until } from "./fake";

const sessions = { items: [], watermark: { epoch: "a", seq: 0 } };

describe("calls", () => {
  test("builds the method tree and reports support", async () => {
    const { api, host } = await setup();
    const answer = api.session.mode.set({ session_id: "s", mode: "plan" });
    host.reply(await host.next("session.mode.set"), { session_id: "s" });
    expect(await answer).toMatchObject({ session_id: "s" });
    expect(api.supports("session.get")).toBe(true);
    expect(api.supports("session.list")).toBe(false);
    expect(api.status).toBe("connected");
    api.close();
  });

  test("turns a host error into ApiError and does not retry it", async () => {
    const { api, host } = await setup();
    const answer = api.session.list({ workspace_id: "w" }).catch((error: unknown) => error);
    host.refuse(await host.next("session.list"), "not_found", true);
    const error = await answer;
    expect(error).toBeInstanceOf(Error);
    expect(error).toBeInstanceOf(ApiError);
    expect(isApiError(error, "not_found")).toBe(true);
    expect(isApiError(error, "timeout")).toBe(false);
    await tick(10);
    expect(host.calls("session.list")).toHaveLength(1);
    api.close();
  });

  test("rejects before connect", async () => {
    const api = createClient(new FakeTransport());
    await expect(api.system.health()).rejects.toMatchObject({ code: "service_unavailable" });
  });

  test("adds request_id to commands and jobs only", async () => {
    const { api, host } = await setup();
    void api.system.health().catch(() => undefined);
    void api.session.delete({ session_id: "s" }).catch(() => undefined);
    void api.session.compact({ session_id: "s" }).catch(() => undefined);
    expect((await host.next("system.health")).request_id).toBeUndefined();
    expect((await host.next("session.delete")).request_id).toMatch(/^[0-9a-f-]{36}$/);
    expect((await host.next("session.compact")).request_id).toMatch(/^[0-9a-f-]{36}$/);
    api.close();
  });

  test("resends a command with the same request_id after reconnecting", async () => {
    const { api, host, transport } = await setup();
    const statuses: ClientStatus[] = [];
    api.onStatus((status) => statuses.push(status));
    const answer = api.session.delete({ session_id: "s" });
    const first = await host.next("session.delete");
    host.drop();
    const again = await transport.handshake(1);
    const second = await again.next("session.delete");
    expect(second.request_id).toBe(first.request_id ?? "missing");
    expect(second.id).not.toBe(first.id);
    again.reply(second);
    expect(await answer).toEqual({});
    expect(statuses).toEqual(["reconnecting", "connected"]);
    api.close();
  });

  test("resends a query and queues calls made while reconnecting", async () => {
    const { api, host, transport } = await setup();
    const first = api.session.list({ workspace_id: "w" });
    await host.next("session.list");
    transport.down = true;
    host.drop();
    const queued = api.system.health();
    await tick(10);
    transport.down = false;
    const again = await transport.handshake(1);
    again.reply(await again.next("session.list"), sessions);
    again.reply(await again.next("system.health"));
    expect(await first).toEqual(sessions);
    expect(await queued).toEqual({});
    api.close();
  });

  test("shares one request between equal queries, not between commands", async () => {
    const { api, host } = await setup();
    const a = api.session.list({ workspace_id: "w", limit: 1 });
    const b = api.session.list({ limit: 1, workspace_id: "w" });
    const other = api.session.list({ workspace_id: "x" });
    void api.session.delete({ session_id: "s" }).catch(() => undefined);
    void api.session.delete({ session_id: "s" }).catch(() => undefined);
    await tick();
    expect(host.calls("session.list")).toHaveLength(2);
    expect(host.calls("session.delete")).toHaveLength(2);
    host.reply(await host.next("session.list"), sessions);
    expect(await a).toEqual(sessions);
    expect(await b).toEqual(sessions);
    host.reply(await host.next("session.list", 1), sessions);
    await other;
    void api.session.list({ workspace_id: "w", limit: 1 }).catch(() => undefined);
    await host.next("session.list", 2);
    api.close();
  });

  test("cancelling one sharer leaves the other", async () => {
    const { api, host } = await setup();
    const abort = new AbortController();
    const a = api.session.list({ workspace_id: "w" }, { signal: abort.signal });
    const b = api.session.list({ workspace_id: "w" });
    abort.abort();
    await expect(a).rejects.toMatchObject({ code: "cancelled" });
    host.reply(await host.next("session.list"), sessions);
    expect(await b).toEqual(sessions);
    api.close();
  });

  test("times out, counting the wait for a reconnect", async () => {
    const { api, host, transport } = await setup();
    await expect(api.system.health({}, { timeoutMs: 5 })).rejects.toMatchObject({
      code: "timeout",
    });
    transport.down = true;
    host.drop();
    await expect(api.session.delete({ session_id: "s" }, { timeoutMs: 15 })).rejects.toMatchObject(
      { code: "timeout" },
    );
    transport.down = false;
    const again = await transport.handshake(1);
    await tick(5);
    // What timed out is forgotten, not sent later.
    expect(again.calls("session.delete")).toHaveLength(0);
    expect(again.calls("system.health")).toHaveLength(0);
    api.close();
  });

  test("an already aborted signal sends nothing", async () => {
    const { api, host } = await setup();
    const abort = new AbortController();
    abort.abort();
    await expect(api.system.health({}, { signal: abort.signal })).rejects.toMatchObject({
      code: "cancelled",
    });
    expect(host.calls("system.health")).toHaveLength(0);
    api.close();
  });
});

describe("connection", () => {
  const client = { name: "test", version: "1" };

  test("closes on a version mismatch", async () => {
    const transport = new FakeTransport();
    const api = createClient(transport);
    const answer = api.connect({ client }).catch((error: unknown) => error);
    const host = await transport.at(0);
    host.reply(await host.next("system.handshake"), { ...HOST, api_version: 5 });
    expect(isApiError(await answer, "version_mismatch")).toBe(true);
    expect(api.status).toBe("closed");
    expect(host.closed).toBe(true);
  });

  test("a host that never answers the handshake ends the connection", async () => {
    jest.useFakeTimers();
    try {
      const transport = new FakeTransport();
      const api = createClient(transport);
      const answer = api.connect({ client }).catch((error: unknown) => error);
      const host = await transport.at(0);
      await host.next("system.handshake");
      jest.advanceTimersByTime(60_000);
      expect(isApiError(await answer, "timeout")).toBe(true);
      expect(host.closed).toBe(true);
    } finally {
      jest.useRealTimers();
    }
  });

  test("a failed first connect can be tried again", async () => {
    const transport = new FakeTransport();
    transport.down = true;
    const api = createClient(transport);
    await expect(api.connect({ client })).rejects.toMatchObject({ code: "service_unavailable" });
    expect(api.status).toBe("idle");
    transport.down = false;
    const connecting = api.connect({ client });
    await transport.handshake(0);
    expect(await connecting).toEqual(HOST);
    api.close();
  });

  test("keeps trying when the handshake fails during a reconnect", async () => {
    const { api, host, transport } = await setup();
    host.drop();
    const second = await transport.at(1);
    second.refuse(await second.next("system.handshake"), "service_unavailable", true);
    await tick();
    expect(second.closed).toBe(true);
    const third = await transport.at(2);
    third.drop();
    await transport.handshake(3);
    await until(() => api.status === "connected");
    api.close();
  });

  test("close cancels what waits, stops reconnecting and can be repeated", async () => {
    const { api, host, transport } = await setup();
    const waiting = api.system.health().catch((error: unknown) => error);
    host.drop();
    api.close();
    api.close();
    expect(isApiError(await waiting, "cancelled")).toBe(true);
    expect(api.status).toBe("closed");
    await tick(15);
    expect(transport.connections).toHaveLength(1);
    await expect(api.system.health()).rejects.toMatchObject({ code: "cancelled" });
    await expect(api.connect({ client })).rejects.toMatchObject({ code: "cancelled" });
  });

  test("close while the transport opens closes that connection", async () => {
    const transport = new FakeTransport();
    const api = createClient(transport);
    const answer = api.connect({ client }).catch((error: unknown) => error);
    api.close();
    expect(await answer).toBeInstanceOf(ApiError);
    await until(() => transport.connections[0]?.closed === true);
  });
});
