import type { Connection, ConnectionHandlers, HostMessage, RequestMessage, Transport } from "../transport";

const LOOPBACK: ReadonlySet<string> = new Set(["localhost", "127.0.0.1", "[::1]"]);

export interface DevTransportOptions {
  /** `ws://127.0.0.1:<port>`, printed by a debug build of the host. */
  url: string;
  token: string;
}

/** WebSocket to the dev port of a debug host, for running the UI in a plain browser. */
export function devTransport({ url, token }: DevTransportOptions): Transport {
  const target = new URL(url);
  if (!["ws:", "wss:"].includes(target.protocol) || !LOOPBACK.has(target.hostname)) {
    throw new Error("Cổng dev chỉ nhận địa chỉ WebSocket trên máy này (loopback).");
  }
  return {
    open(handlers: ConnectionHandlers): Promise<Connection> {
      return new Promise((resolve, reject) => {
        const failed = (): Error => new Error("Không mở được cổng dev.");
        let socket: WebSocket;
        try {
          // The token goes in a subprotocol so that it does not show up in logged URLs.
          socket = new WebSocket(target, ["windagent.v4", `token.${token}`]);
        } catch {
          // The constructor's own message would repeat the token.
          reject(failed());
          return;
        }
        let ended = false;
        const end = (): void => {
          ended = true;
          socket.close();
        };
        const lose = (reason: string): void => {
          if (ended) return;
          end();
          handlers.onClose(reason);
        };
        socket.onopen = () => {
          socket.onerror = null;
          socket.onclose = () => lose("Cổng dev đã đóng.");
          resolve({
            send(message: RequestMessage): void {
              // A browser drops what is sent on a closing socket without saying so.
              if (socket.readyState !== WebSocket.OPEN) throw failed();
              socket.send(JSON.stringify(message));
            },
            close: end,
          });
        };
        socket.onerror = socket.onclose = () => reject(failed());
        socket.onmessage = ({ data }) => {
          if (ended) return;
          let message: HostMessage;
          try {
            // Each text frame is one message of the host.
            message = JSON.parse(String(data)) as HostMessage;
          } catch {
            lose("Host gửi một khung không đọc được.");
            return;
          }
          handlers.onMessage(message);
        };
      });
    },
  };
}
