import type { MethodName, MethodTypes } from "../../src/generated/methods";
import type { ApiError, Item, SessionEvent, Turn, Watermark } from "../../src/generated/types";
import { mockTransport, MOCK_WORKSPACE_ID, type MockOptions } from "../../src/mock/index";
import type { Connection, EventFrame, ResponseMessage } from "../../src/transport";

export class RpcFailure extends Error {
  constructor(readonly data: ApiError) {
    super(`${data.code}: ${data.message}`);
  }
}

/** Drives the mock at the transport level, on its virtual clock. */
export async function connect(options: MockOptions = {}) {
  const mock = mockTransport(options);
  mock.control.advance(0);
  const events: EventFrame[] = [];
  const responses = new Map<number, ResponseMessage>();
  const closed: string[] = [];
  let connection: Connection;
  let nextId = 0;

  const open = async (greet = true) => {
    connection = await mock.transport.open({
      onMessage: (message) => {
        if ("method" in message) events.push(message.params);
        else responses.set(message.id, message);
      },
      onClose: (reason) => closed.push(reason),
    });
    if (greet) send("system.handshake", { api_version: 4, client: { name: "test", version: "1" } });
  };

  const send = <M extends MethodName>(
    method: M,
    params: MethodTypes[M]["params"],
    requestId?: string,
  ): MethodTypes[M]["result"] => {
    const id = ++nextId;
    connection.send({
      jsonrpc: "2.0",
      id,
      method,
      params,
      request_id: requestId ?? `req_${id}`,
    });
    mock.control.advance(0);
    const response = responses.get(id);
    if (!response) throw new Error(`no answer to ${method}`);
    if (response.error) throw new RpcFailure(response.error.data);
    return response.result as MethodTypes[M]["result"];
  };

  await open();

  const newSession = (title?: string) =>
    send("session.create", {
      workspace_id: MOCK_WORKSPACE_ID,
      model_ref: { provider_id: "openrouter", model_id: "claude-sonnet" },
      ...(title !== undefined && { title }),
    }).session.session_id;

  const startTurn = (sessionId: string, text = "Chạy test giúp mình") =>
    send("turn.start", { session_id: sessionId, content: [{ type: "text", text }] }).turn;

  const turnStates = (turnId: string) =>
    events
      .filter((event) => event.type === "turn.updated")
      .map((event) => event.data as Turn)
      .filter((turn) => turn.turn_id === turnId)
      .map((turn) => turn.state);

  return {
    ...mock,
    events,
    closed,
    send,
    open,
    newSession,
    startTurn,
    turnStates,
    advance: (ms: number) => mock.control.advance(ms),
  };
}

/** What a screen does with the events of `session:<id>`. */
export function applyEvents(items: Item[], frames: EventFrame[], since: Watermark): Item[] {
  const result = structuredClone(items);
  for (const frame of frames) {
    if (frame.seq <= since.seq) continue;
    const event = { type: frame.type, data: structuredClone(frame.data) } as SessionEvent;
    if (event.type === "item.added") result.push(event.data);
    else if (event.type === "item.text") {
      const body = result.find((item) => item.item_id === event.data.item_id)?.body;
      if (body?.type !== "assistant_message" && body?.type !== "reasoning") {
        throw new Error("text for an unknown item");
      }
      body.text += event.data.text;
    } else if (event.type === "item.updated") {
      const at = result.findIndex((item) => item.item_id === event.data.item_id);
      if (at < 0) throw new Error("update of an unknown item");
      result[at] = event.data;
    }
  }
  return result;
}
