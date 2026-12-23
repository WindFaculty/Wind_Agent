import { createClient, type Client, type ClientOptions } from "../../src";
import type { ErrorCode, HandshakeResult } from "../../src/generated/types";
import type { ConnectionHandlers, RequestMessage, Transport } from "../../src/transport";

export const HOST: HandshakeResult = {
  api_version: 4,
  build_id: "test",
  host_version: "0.0.0",
  max_frame_bytes: 1_000_000,
  methods: ["session.get"],
  services: [],
};

export const tick = (ms = 0): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

export async function until(condition: () => boolean, label = "condition"): Promise<void> {
  for (let i = 0; i < 200; i += 1) {
    if (condition()) return;
    await tick(1);
  }
  throw new Error(`Timed out waiting for ${label}`);
}

export class FakeConnection {
  readonly sent: RequestMessage[] = [];
  closed = false;

  constructor(private readonly handlers: ConnectionHandlers) {}

  calls(method: string): RequestMessage[] {
    return this.sent.filter((message) => message.method === method);
  }

  async next(method: string, index = 0): Promise<RequestMessage> {
    await until(() => this.calls(method).length > index, `${method} #${index}`);
    const message = this.calls(method)[index];
    if (!message) throw new Error(method);
    return message;
  }

  reply(request: RequestMessage, result: unknown = {}): void {
    this.handlers.onMessage({ jsonrpc: "2.0", id: request.id, result });
  }

  refuse(request: RequestMessage, code: ErrorCode, retryable = false): void {
    this.handlers.onMessage({
      jsonrpc: "2.0",
      id: request.id,
      error: { code: -32000, message: code, data: { code, message: code, retryable } },
    });
  }

  /** Answers an `event.subscribe` with the same watermark for every topic. */
  accept(request: RequestMessage, seq = 0, epoch = "a", resync_required = false): void {
    const { topics } = request.params as { topics: { topic: string }[] };
    this.reply(request, {
      topics: topics.map(({ topic }) => ({
        topic,
        watermark: { epoch, seq },
        resync_required,
      })),
    });
  }

  event(topic: string, seq: number, epoch = "a", type = "notice", data: unknown = {}): void {
    this.handlers.onMessage({
      jsonrpc: "2.0",
      method: "event",
      params: { topic, epoch, seq, type, data },
    });
  }

  drop(): void {
    this.closed = true;
    this.handlers.onClose("test");
  }
}

export class FakeTransport implements Transport {
  readonly connections: FakeConnection[] = [];
  /** `open` rejects while set. */
  down = false;

  async open(handlers: ConnectionHandlers) {
    if (this.down) throw new Error("down");
    const connection = new FakeConnection(handlers);
    this.connections.push(connection);
    return {
      send: (message: RequestMessage) => {
        connection.sent.push(structuredClone(message));
      },
      close: () => {
        connection.closed = true;
      },
    };
  }

  async at(index: number): Promise<FakeConnection> {
    await until(() => this.connections.length > index, `connection #${index}`);
    const connection = this.connections[index];
    if (!connection) throw new Error("no connection");
    return connection;
  }

  /** Waits for connection `index` and answers its handshake. */
  async handshake(index: number): Promise<FakeConnection> {
    const connection = await this.at(index);
    connection.reply(await connection.next("system.handshake"), HOST);
    return connection;
  }
}

export async function setup(options: ClientOptions = {}) {
  const transport = new FakeTransport();
  const api: Client = createClient(transport, {
    reconnect: { initialMs: 2, maxMs: 4 },
    ...options,
  });
  const connecting = api.connect({ client: { name: "test", version: "1" } });
  const host = await transport.handshake(0);
  await connecting;
  return { api, transport, host };
}
