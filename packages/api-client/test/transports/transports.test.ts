import { describe, expect, test } from "bun:test";

import { devTransport, tauriTransport } from "../../src";
import type { HostMessage, RequestMessage } from "../../src/transport";
import { tick, until } from "../client/fake";

const request = (id: number): RequestMessage => ({
  jsonrpc: "2.0",
  id,
  method: "system.health",
  params: {},
});

function recorder() {
  const messages: HostMessage[] = [];
  const closed: string[] = [];
  return {
    messages,
    closed,
    handlers: {
      onMessage: (message: HostMessage) => void messages.push(message),
      onClose: (reason: string) => void closed.push(reason),
    },
  };
}

function fakeTauri() {
  const calls: [string, Record<string, unknown> | undefined][] = [];
  const channels: { onmessage: (message: unknown) => void }[] = [];
  const state = { failSend: false };
  const releases: (() => void)[] = [];
  let held = false;
  class Channel {
    onmessage: (message: unknown) => void = () => undefined;
    constructor() {
      channels.push(this);
    }
  }
  const invoke = async (command: string, args?: Record<string, unknown>): Promise<unknown> => {
    calls.push([command, args]);
    if (command === "api_open") return { connection_id: 7 };
    if (command === "api_send" && state.failSend) throw new Error("broken");
    if (command === "api_send" && held) await new Promise<void>((done) => releases.push(done));
    return undefined;
  };
  return {
    core: { invoke, Channel },
    calls,
    channels,
    state,
    releases,
    hold: () => (held = true),
    names: () => calls.map(([command]) => command),
  };
}

describe("tauriTransport", () => {
  test("opens, sends in order and closes", async () => {
    const tauri = fakeTauri();
    const seen = recorder();
    const connection = await tauriTransport(tauri.core).open(seen.handlers);
    expect(tauri.calls[0]?.[1]?.["channel"]).toBe(tauri.channels[0]);

    tauri.hold();
    connection.send(request(1));
    connection.send(request(2));
    await tick();
    expect(tauri.names()).toEqual(["api_open", "api_send"]);
    tauri.releases.shift()?.();
    await until(() => tauri.releases.length === 1);
    expect(tauri.calls.slice(1).map(([, args]) => args)).toEqual([
      { connectionId: 7, message: request(1) },
      { connectionId: 7, message: request(2) },
    ]);

    tauri.channels[0]?.onmessage({ jsonrpc: "2.0", id: 1, result: {} });
    connection.close();
    tauri.channels[0]?.onmessage({ closed: "bye" });
    expect(seen.messages).toHaveLength(1);
    expect(seen.closed).toEqual([]);
    expect(tauri.calls.at(-1)).toEqual(["api_close", { connectionId: 7 }]);
  });

  test("reports a closed channel once", async () => {
    const tauri = fakeTauri();
    const seen = recorder();
    await tauriTransport(tauri.core).open(seen.handlers);
    tauri.channels[0]?.onmessage({ closed: "host stopped" });
    tauri.channels[0]?.onmessage({ closed: "again" });
    expect(seen.closed).toEqual(["host stopped"]);
  });

  test("a failed send ends the connection", async () => {
    const tauri = fakeTauri();
    const seen = recorder();
    const connection = await tauriTransport(tauri.core).open(seen.handlers);
    tauri.state.failSend = true;
    connection.send(request(1));
    connection.send(request(2));
    await until(() => seen.closed.length === 1);
    await tick();
    expect(tauri.names()).toEqual(["api_open", "api_send", "api_close"]);
  });
});

describe("devTransport", () => {
  test("refuses hosts other than loopback", () => {
    for (const url of [
      "ws://example.com:1234",
      "ws://10.0.0.2:1234",
      "ws://127.0.0.1.example.com",
      "ws://localhost@example.com",
      "http://127.0.0.1:1234",
    ]) {
      expect(() => devTransport({ url, token: "t" })).toThrow("loopback");
    }
    for (const url of ["ws://127.0.0.1:1", "ws://localhost:1", "ws://[::1]:1"]) {
      expect(() => devTransport({ url, token: "t" })).not.toThrow();
    }
  });

  test("talks JSON over a WebSocket and sends the token as a subprotocol", async () => {
    const offered: string[] = [];
    const urls: string[] = [];
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      fetch(req, instance) {
        offered.push(req.headers.get("sec-websocket-protocol") ?? "");
        urls.push(req.url);
        const upgraded = instance.upgrade(req, {
          data: undefined,
          headers: { "sec-websocket-protocol": "windagent.v4" },
        });
        return upgraded ? undefined : new Response(null, { status: 400 });
      },
      websocket: {
        message(socket, data) {
          const { id } = JSON.parse(String(data)) as RequestMessage;
          if (id === 2) socket.close();
          else socket.send(JSON.stringify({ jsonrpc: "2.0", id, result: {} }));
        },
      },
    });
    const url = `ws://127.0.0.1:${server.port}`;
    try {
      const seen = recorder();
      const connection = await devTransport({ url, token: "abc123" }).open(seen.handlers);
      expect(offered[0]?.split(",").map((part) => part.trim())).toEqual([
        "windagent.v4",
        "token.abc123",
      ]);
      expect(urls[0]).not.toContain("abc123");
      connection.send(request(1));
      await until(() => seen.messages.length === 1);
      connection.send(request(2));
      await until(() => seen.closed.length === 1);
      expect(() => connection.send(request(3))).toThrow();

      const mine = recorder();
      (await devTransport({ url, token: "abc123" }).open(mine.handlers)).close();
      await tick(20);
      expect(mine.closed).toEqual([]);
    } finally {
      await server.stop(true);
    }
    await expect(
      devTransport({ url, token: "abc123" }).open(recorder().handlers),
    ).rejects.toThrow("Không mở được cổng dev.");
  });
});
