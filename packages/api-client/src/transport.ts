import type { ApiError } from "./generated/types";

/** A call, as sent on the wire (JSON-RPC 2.0). */
export interface RequestMessage {
  jsonrpc: "2.0";
  id: number;
  method: string;
  params: unknown;
  /** Set on commands and jobs, so sending one twice does not do the work twice. */
  request_id?: string;
}

export interface ResponseMessage {
  jsonrpc: "2.0";
  id: number;
  result?: unknown;
  error?: { code: number; message: string; data: ApiError };
}

export interface EventFrame {
  topic: string;
  epoch: string;
  seq: number;
  type: string;
  data?: unknown;
}

export interface EventMessage {
  jsonrpc: "2.0";
  method: "event";
  params: EventFrame;
}

export type HostMessage = ResponseMessage | EventMessage;

export interface ConnectionHandlers {
  onMessage(message: HostMessage): void;
  /** Called once, when the connection ends for any reason other than `close()`. */
  onClose(reason: string): void;
}

export interface Connection {
  send(message: RequestMessage): void;
  close(): void;
}

/** Carries messages between the client and a host. It knows nothing about methods. */
export interface Transport {
  open(handlers: ConnectionHandlers): Promise<Connection>;
}
