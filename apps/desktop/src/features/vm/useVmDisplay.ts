import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import type { VmDisplayLeaseHolder } from "../../generated/protocol";
import { activeHost } from "../../state/runtime";
import { VmDisplayConnection, type VmDisplayPhase } from "./vmDisplayCore";

export interface VmDisplayHook {
  /** Có URL relay để gắn viewer noVNC. */
  viewerActive: boolean;
  phase: VmDisplayPhase;
  viewOnly: boolean;
  error: string | undefined;
  leaseError: string | undefined;
  guestConnected: boolean;
  /** Bên đang giữ quyền điều khiển màn hình (mặc định agent). */
  holder: VmDisplayLeaseHolder;
  containerRef: RefObject<HTMLDivElement | null>;
  openDisplay: () => void;
  closeDisplay: () => void;
  setViewOnly: (value: boolean) => void;
  setLease: (holder: VmDisplayLeaseHolder) => void;
}

const STATUS_POLL_MS = 2_000;

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Điều khiển màn hình trực tiếp của một phiên: gọi `vm/display_*` và gắn noVNC. */
export function useVmDisplay(sessionId: string): VmDisplayHook {
  const [wsUrl, setWsUrl] = useState<string | undefined>(undefined);
  const [phase, setPhase] = useState<VmDisplayPhase>("idle");
  const [viewOnly, setViewOnlyState] = useState(true);
  const [error, setError] = useState<string | undefined>(undefined);
  const [leaseError, setLeaseError] = useState<string | undefined>(undefined);
  const [guestConnected, setGuestConnected] = useState(false);
  const [holder, setHolderState] = useState<VmDisplayLeaseHolder>("agent");
  const containerRef = useRef<HTMLDivElement | null>(null);
  const connectionRef = useRef<VmDisplayConnection | null>(null);
  const openingRef = useRef(false);
  const generationRef = useRef(0);
  const wsUrlRef = useRef<string | undefined>(undefined);
  const mountedRef = useRef(true);
  const sessionRef = useRef(sessionId);

  wsUrlRef.current = wsUrl;
  sessionRef.current = sessionId;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Đổi phiên: về trạng thái ban đầu; cleanup đóng màn hình của phiên cũ.
  useEffect(() => {
    setWsUrl(undefined);
    setPhase("idle");
    setError(undefined);
    setLeaseError(undefined);
    setGuestConnected(false);
    setHolderState("agent");
  }, [sessionId]);

  // Đổi phiên: dừng viewer cũ, đóng màn hình cũ nếu đang mở.
  useEffect(() => {
    return () => {
      generationRef.current += 1;
      const wasActive = openingRef.current || wsUrlRef.current !== undefined;
      openingRef.current = false;
      if (wasActive) {
        try {
          void activeHost()
            .call("vm/display_close", { session_id: sessionId })
            .catch(() => {});
        } catch {
          // Host chưa kết nối thì thôi.
        }
      }
    };
  }, [sessionId]);

  // Gắn noVNC khi có ws_url; dọn kết nối khi đóng hoặc đổi URL.
  useEffect(() => {
    if (!wsUrl) return;
    const target = containerRef.current;
    if (!target) return;
    let alive = true;
    const connection = new VmDisplayConnection({
      target,
      url: wsUrl,
      refreshUrl: async () => {
        const ticket = await activeHost().call("vm/display_ticket", {
          session_id: sessionId,
        });
        return ticket.ws_url;
      },
      viewOnly,
      onPhase: (next, detail) => {
        if (!alive) return;
        setPhase(next);
        if (next === "error") {
          setError(detail ?? "noVNC");
        } else if (next === "connected") {
          setError(undefined);
        }
      },
    });
    connectionRef.current = connection;
    void connection.start();
    return () => {
      alive = false;
      connection.stop();
      if (connectionRef.current === connection) connectionRef.current = null;
    };
    // viewOnly được đồng bộ ở effect riêng để không tạo lại kết nối khi đổi chế độ.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wsUrl, sessionId]);

  useEffect(() => {
    connectionRef.current?.setViewOnly(viewOnly);
  }, [viewOnly]);

  // Poll trạng thái relay để biết guest đã nối lại chưa (chỉ phụ trợ hiển thị).
  useEffect(() => {
    if (!wsUrl) return;
    let alive = true;
    const poll = async () => {
      try {
        const status = await activeHost().call("vm/display_status", {
          session_id: sessionId,
        });
        if (alive) {
          setGuestConnected(status.guest_connected);
          if (status.holder) setHolderState(status.holder);
        }
      } catch {
        // Lỗi trạng thái không làm hỏng viewer.
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), STATUS_POLL_MS);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [wsUrl, sessionId]);

  const openDisplay = useCallback(() => {
    if (openingRef.current) return;
    if (wsUrlRef.current !== undefined) {
      // Viewer lỗi còn giữ URL: dừng kết nối cũ để lần mở lại gắn RFB mới.
      connectionRef.current?.stop();
      connectionRef.current = null;
      setWsUrl(undefined);
    }
    openingRef.current = true;
    const generation = generationRef.current + 1;
    generationRef.current = generation;
    setError(undefined);
    setLeaseError(undefined);
    setGuestConnected(false);
    setPhase("starting");
    void (async () => {
      try {
        const result = await activeHost().call("vm/display_open", {
          session_id: sessionId,
        });
        if (!mountedRef.current || generation !== generationRef.current) {
          // Mở về muộn sau khi đã đóng/đổi phiên: đóng bù phía host để
          // không để lại relay/dịch vụ không ai biết.
          try {
            void activeHost()
              .call("vm/display_close", { session_id: sessionId })
              .catch(() => {});
          } catch {
            // Host chưa kết nối thì thôi.
          }
          return;
        }
        if (result.state === "connected") setGuestConnected(true);
        setHolderState(result.holder ?? "agent");
        setPhase("starting");
        setWsUrl(result.ws_url);
      } catch (e) {
        if (!mountedRef.current || generation !== generationRef.current) return;
        setPhase("error");
        setError(messageOf(e));
      } finally {
        if (generation === generationRef.current) openingRef.current = false;
      }
    })();
  }, [sessionId]);

  const closeDisplay = useCallback(() => {
    generationRef.current += 1;
    openingRef.current = false;
    connectionRef.current?.stop();
    connectionRef.current = null;
    setWsUrl(undefined);
    setPhase("idle");
    setError(undefined);
    setLeaseError(undefined);
    setGuestConnected(false);
    setHolderState("agent");
    try {
      void activeHost()
        .call("vm/display_close", { session_id: sessionId })
        .catch(() => {});
    } catch {
      // Host chưa kết nối thì thôi.
    }
  }, [sessionId]);

  const setViewOnly = useCallback((value: boolean) => {
    setViewOnlyState(value);
  }, []);

  const setLease = useCallback(
    (next: VmDisplayLeaseHolder) => {
      setLeaseError(undefined);
      void (async () => {
        try {
          const result = await activeHost().call("vm/display_lease", {
            session_id: sessionId,
            holder: next,
          });
          if (!mountedRef.current || sessionRef.current !== sessionId) return;
          setHolderState(result.holder);
          if (result.holder === "human") setViewOnlyState(false);
        } catch (e) {
          if (!mountedRef.current || sessionRef.current !== sessionId) return;
          setLeaseError(messageOf(e));
        }
      })();
    },
    [sessionId],
  );

  return {
    viewerActive: wsUrl !== undefined,
    phase,
    viewOnly,
    error,
    leaseError,
    guestConnected,
    holder,
    containerRef,
    openDisplay,
    closeDisplay,
    setViewOnly,
    setLease,
  };
}
