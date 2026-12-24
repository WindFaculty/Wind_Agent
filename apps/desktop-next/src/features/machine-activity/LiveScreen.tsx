import { useEffect, useRef, useState } from "react";
import { isApiError, useClient, type Client } from "@/shared/api";
import { Button } from "@/shared/ui/Button";
import { State, type Tone } from "@/shared/ui/State";
import { DisplayClaims, LiveDisplay, type LiveState } from "./liveDisplay";
import css from "./MachineActivity.module.css";

function captionOf(state: LiveState): readonly [Tone, string] {
  if (state.phase === "connected") return ["run", "Trực tiếp"];
  if (state.phase === "reconnecting") return ["need", "Đang nối lại"];
  if (state.phase === "preparing") return ["need", "Đang chuẩn bị"];
  if (state.phase === "error") return ["stop", "Không mở được màn hình"];
  return ["idle", "Đang nối"];
}

/** The first time, the shared machine installs what a screen needs. */
const isPreparing = (error: unknown): boolean =>
  isApiError(error, "invalid_state") && error.details?.state === "building";

const claimsByClient = new WeakMap<Client, DisplayClaims>();

function claimsOf(client: Client): DisplayClaims {
  let claims = claimsByClient.get(client);
  if (!claims) {
    claims = new DisplayClaims();
    claimsByClient.set(client, claims);
  }
  return claims;
}

/** View-only live stream of a running VM screen via noVNC. The shared machine has one screen per session. */
export function LiveScreen({ vmId, sessionId }: { vmId: string; sessionId: string | undefined }) {
  const client = useClient();
  const viewportRef = useRef<HTMLDivElement>(null);
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<LiveState>({ phase: "connecting" });

  useEffect(() => {
    const target = viewportRef.current;
    if (!target) return;
    let alive = true;
    const claims = claimsOf(client);
    const screen = { vm_id: vmId, ...(sessionId !== undefined && { session_id: sessionId }) };
    const key = `${vmId}/${sessionId ?? ""}`;
    const token = claims.claim(key);

    const connection = new LiveDisplay({
      target,
      api: {
        open: () => client.vm.display.open(screen),
        ticket: () => client.vm.display.ticket(screen),
        close: () => {
          // Do not close a relay that a newer mount for the same screen just opened.
          if (claims.superseded(key, token)) return Promise.resolve();
          return client.vm.display.close(screen);
        },
      },
      isPreparing,
      onState: (next) => {
        if (alive) setState(next);
      },
    });

    // Defer start past React StrictMode's synchronous mount/cleanup/remount pass
    // so only the surviving effect opens a display connection.
    queueMicrotask(() => {
      if (alive) void connection.start();
    });

    return () => {
      alive = false;
      claims.release(key, token);
      connection.stop();
    };
  }, [client, vmId, sessionId, attempt]);

  const [captionTone, captionText] = captionOf(state);

  return (
    <div className={css.live}>
      <div className={css.frame}>
        {/* Read-only viewport: inert and pointer-events: none block focus, keys and mouse. */}
        <div
          ref={viewportRef}
          className={css.viewport}
          inert
          tabIndex={-1}
          aria-label="Màn hình trực tiếp chỉ xem"
        />
        {state.phase === "connecting" && (
          <div className={css.overlay} role="status">
            <State tone="run">Đang nối tới màn hình…</State>
          </div>
        )}
        {state.phase === "preparing" && (
          <div className={css.overlay} role="status">
            <State tone="need">Máy đang chuẩn bị màn hình</State>
            <p>Lần đầu có thể mất vài phút. Hình sẽ tự hiện khi xong.</p>
          </div>
        )}
        {state.phase === "reconnecting" && (
          <div className={css.overlay} role="status">
            <State tone="need">Mất kết nối, đang nối lại…</State>
          </div>
        )}
        {state.phase === "error" && (
          <div className={css.overlay} role="alert">
            <p className={css.error}>
              {state.error ? `Không mở được màn hình: ${state.error}` : "Không mở được màn hình."}
            </p>
            <Button
              onClick={() => {
                setState({ phase: "connecting" });
                setAttempt((count) => count + 1);
              }}
            >
              Thử lại
            </Button>
          </div>
        )}
      </div>
      <div className={css.caption} role="status">
        <State tone={captionTone}>{captionText}</State>
        <span>Chỉ xem</span>
      </div>
    </div>
  );
}
