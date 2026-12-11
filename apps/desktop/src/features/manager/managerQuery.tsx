import { useCallback, useEffect, useState, type KeyboardEvent } from "react";
import { vi } from "../../i18n/vi";
import type { Method, MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { rpcError } from "./managerActions";

export const noParams = {};

export function useManagerQuery<M extends Method>(
  host: HostClient, method: M, params: MethodTypes[M]["params"], revision = 0,
) {
  const request = useCallback(() => host.call(method, params), [host, method, params]);
  return useManagerRequest(request, revision);
}

interface ManagerRequest<T> {
  (signal: AbortSignal): Promise<T>;
}

export function useManagerRequest<T>(request: ManagerRequest<T>, revision: number) {
  const [refresh, setRefresh] = useState(0);
  const [response, setResponse] = useState<{
    request: typeof request;
    data?: T;
    error?: string;
  }>();
  useEffect(() => {
    const controller = new AbortController();
    setResponse((previous) => previous?.request === request && previous.data
      ? { request, data: previous.data }
      : undefined);
    void request(controller.signal).then(
      (data) => { if (!controller.signal.aborted) setResponse({ request, data }); },
      (error: unknown) => {
        if (!controller.signal.aborted) setResponse({ request, error: rpcError(error)?.code ?? "internal" });
      },
    );
    return () => controller.abort();
  }, [request, revision, refresh]);
  return {
    data: response?.request === request ? response.data : undefined,
    error: response?.request === request ? response.error : undefined,
    reload: () => setRefresh((value) => value + 1),
  };
}

export function LoadState({ label, error, reload, message }: {
  label: string; error?: string; reload: () => void; message?: string;
}) {
  return error ? (
    <div>
      <p role="alert" className="error-text">{message ?? vi.manager.loadFailed(label)}</p>
      <button type="button" className="small" onClick={reload}>{vi.app.retry}</button>
    </div>
  ) : <p role="status">{vi.common.loading}</p>;
}

export function focusManagerRow(event: KeyboardEvent<HTMLElement>) {
  const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
  if (!step) return;
  const rows = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("[data-manager-row]"));
  const index = rows.findIndex((row) => row === event.target);
  if (index < 0) return;
  event.preventDefault();
  rows[(index + step + rows.length) % rows.length]?.focus();
}

export function managerTime(value: number) {
  return new Date(value).toLocaleString("vi-VN");
}
