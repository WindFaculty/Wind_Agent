import type { Connection, ConnectionHandlers, HostMessage, RequestMessage, Transport } from "../transport";

/** The two pieces of `@tauri-apps/api/core` this transport needs. */
export interface TauriCore {
  invoke(command: string, args?: Record<string, unknown>): Promise<unknown>;
  Channel: new () => { onmessage: (message: unknown) => void };
}

/** The desktop bridge. Each message of the channel is from the host, or `{ closed }` once. */
export function tauriTransport({ invoke, Channel }: TauriCore): Transport {
  return {
    async open(handlers: ConnectionHandlers): Promise<Connection> {
      const channel = new Channel();
      let ended = false;
      let connectionId: number | undefined;
      const release = (): void => {
        if (connectionId !== undefined) {
          void invoke("api_close", { connectionId }).catch(() => undefined);
        }
      };
      const lose = (reason: string): void => {
        if (ended) return;
        ended = true;
        handlers.onClose(reason);
      };
      channel.onmessage = (message) => {
        if (ended) return;
        // The bridge sends exactly these two shapes.
        const received = message as HostMessage | { closed: string };
        if ("closed" in received) lose(received.closed);
        else handlers.onMessage(received);
      };
      // The command answers with this shape.
      const opened = (await invoke("api_open", { channel })) as { connection_id: number };
      connectionId = opened.connection_id;

      // Commands may run concurrently in the bridge, so each waits for the one before.
      let queue: Promise<unknown> = Promise.resolve();
      return {
        send(message: RequestMessage): void {
          queue = queue.then(async () => {
            if (ended) return;
            try {
              await invoke("api_send", { connectionId, message });
            } catch {
              release();
              lose("Không gửi được tới host.");
            }
          });
        },
        close(): void {
          ended = true;
          release();
        },
      };
    },
  };
}
