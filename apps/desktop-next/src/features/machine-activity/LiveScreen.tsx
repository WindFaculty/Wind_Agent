import { useEffect, useRef, useState } from "react";
import { noteDisplayStatus, useDisplayStatus } from "@/entities/machine";
import { useClient, type Client } from "@/shared/api";
import { Button } from "@/shared/ui/Button";
import { State, type Tone } from "@/shared/ui/State";
import { DisplayClaims, LiveDisplay, type LiveState } from "./liveDisplay";
import css from "./MachineActivity.module.css";

function captionOf(state: LiveState, guestConnected: boolean): readonly [Tone, string] {
  if (state.phase === "connected") {
    return guestConnected ? ["run", "Trực tiếp"] : ["idle", "Đang chờ máy ảo gửi hình…"];
  }
  if (state.phase === "reconnecting") return ["need", "Đang nối lại"];
  if (state.phase === "error") return ["stop", "Không mở được màn hình"];
  return ["idle", "Đang nối"];
}

const claimsByClient = new WeakMap<Client, DisplayClaims>();

function claimsOf(client: Client): DisplayClaims {
  let claims = claimsByClient.get(client);
  if (!claims) {
    claims = new DisplayClaims();
    claimsByClient.set(client, claims);
  }
  return claims;
}

/** View-only live stream of a running VM screen via noVNC. */
export function LiveScreen({ vmId }: { vmId: string }) {
  const client = useClient();
  const displayStatus = useDisplayStatus(vmId);
  const viewportRef = useRef<HTMLDivElement>(null);
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<LiveState>({ phase: "connecting", guestConnected: false });

  useEffect(() => {
    const target = viewportRef.current;
    if (!target) return;
    let alive = true;
    const claims = claimsOf(client);
    const token = claims.claim(vmId);

    const connection = new LiveDisplay({
      target,
      api: {
        open: async () => {
          const result = await client.vm.display.open({ vm_id: vmId });
          if (alive) noteDisplayStatus(client, vmId, result.status);
          return result;
        },
        ticket: () => client.vm.display.ticket({ vm_id: vmId }),
        close: () => {
          // Do not close a relay that a newer mount for the same VM just opened.
          if (claims.superseded(vmId, token)) return Promise.resolve();
          return client.vm.display.close({ vm_id: vmId });
        },
      },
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
      claims.release(vmId, token);
      connection.stop();
    };
  }, [client, vmId, attempt]);

  const guestConnected = displayStatus?.guest_connected ?? state.guestConnected;
  const [captionTone, captionText] = captionOf(state, guestConnected);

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
                setState({ phase: "connecting", guestConnected: false });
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
