import { useEffect, useMemo, useRef, useState } from "react";
import { useCall } from "@/entities/call";
import { activeTurn, useLoadOlder, useSession } from "@/entities/session";
import { ApiError, useClient, type ContentBlock, type SessionView } from "@/shared/api";
import { AUTO } from "@/shared/lib/model";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Empty, Pane, PaneHead } from "@/shared/ui/Pane";
import css from "./ChatPanel.module.css";
import { CallBox } from "./CallBox";
import { Composer } from "./Composer";
import { SessionPicker } from "./SessionPicker";
import { EntryView } from "./Timeline";
import { timeline } from "./entries";

const explain = (error: unknown): string => (error instanceof ApiError ? error.message : String(error));

function Log({ view }: { view: SessionView }) {
  const loadOlder = useLoadOlder();
  const [loading, setLoading] = useState(false);
  const entries = useMemo(() => timeline(view.items), [view.items]);
  const box = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  // Follow new text only while the reader is at the end.
  useEffect(() => {
    if (atEnd.current) box.current?.scrollTo({ top: box.current.scrollHeight });
  }, [entries]);

  const turn = activeTurn(view);
  const failed = view.turns.at(-1);
  const retry = turn && view.model_call?.state === "retrying" ? view.model_call : undefined;
  const cursor = view.next_cursor;

  async function older() {
    if (cursor === undefined) return;
    setLoading(true);
    await loadOlder(view.session.session_id, cursor).catch(() => {});
    setLoading(false);
  }

  return (
    <div
      ref={box}
      className={css.log}
      onScroll={({ currentTarget: el }) => {
        atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
      }}
    >
      {cursor !== undefined && (
        <Button className={css.older} disabled={loading} onClick={() => void older()}>
          {loading ? "Đang tải…" : "Xem phần cũ hơn"}
        </Button>
      )}
      {entries.length === 0 && <Empty>Nói điều bạn muốn làm. Agent chính lập kế hoạch rồi chia việc cho worker.</Empty>}
      {entries.map((entry) => (
        <EntryView key={entry.id} entry={entry} />
      ))}
      {turn && (
        <p className={css.working} role="status">
          {retry
            ? `${retry.reason ?? "Model chưa trả lời."} Đang thử lại lần ${retry.attempt}.`
            : turn.state === "cancelling"
              ? "Đang dừng…"
              : "Agent chính đang làm…"}
        </p>
      )}
      {failed?.state === "failed" && <p className={css.failed}>{failed.error?.message ?? "Lượt này không xong."}</p>}
    </div>
  );
}

export function ChatPanel({ workspaceId }: { workspaceId: string }) {
  const client = useClient();
  const { sessionId, openSession } = useNavigation();
  const state = useSession(sessionId);
  const [problem, setProblem] = useState<string>();
  const view = state.status === "ready" ? state.data : undefined;
  const turn = view && activeTurn(view);
  const voice = useCall(sessionId === undefined ? undefined : { kind: "session", session_id: sessionId });

  useEffect(() => setProblem(undefined), [sessionId]);

  /** The conversation on screen; the first message or call makes one. */
  async function ensureSession(): Promise<string> {
    if (sessionId !== undefined) return sessionId;
    const { session } = await client.session.create({ workspace_id: workspaceId, model_ref: AUTO });
    openSession(session.session_id);
    return session.session_id;
  }

  async function talk() {
    setProblem(undefined);
    try {
      await voice.start({ kind: "session", session_id: await ensureSession() });
    } catch (error) {
      setProblem(explain(error));
    }
  }

  async function send(content: ContentBlock[]): Promise<boolean> {
    setProblem(undefined);
    try {
      const target = await ensureSession();
      if (turn) {
        const { accepted } = await client.turn.steer({ session_id: target, turn_id: turn.turn_id, content });
        if (accepted) return true;
      }
      await client.turn.start({ session_id: target, content });
      return true;
    } catch (error) {
      setProblem(explain(error));
      return false;
    }
  }

  function stop() {
    if (!view || !turn) return;
    client.turn
      .cancel({ session_id: view.session.session_id, turn_id: turn.turn_id })
      .catch((error: unknown) => setProblem(explain(error)));
  }

  return (
    <Pane aria-label="Trò chuyện với agent chính">
      <PaneHead title={<SessionPicker workspaceId={workspaceId} current={view?.session} />} />
      {view ? (
        <Log key={view.session.session_id} view={view} />
      ) : sessionId === undefined ? (
        <Empty>Nói điều bạn muốn làm. Agent chính lập kế hoạch rồi chia việc cho worker.</Empty>
      ) : state.status === "error" ? (
        <Empty>
          {state.error.message}
          {state.error.code === "not_found" ? (
            <Button onClick={() => openSession(undefined)}>Tạo hội thoại mới</Button>
          ) : (
            <Button onClick={state.retry}>Thử lại</Button>
          )}
        </Empty>
      ) : (
        <Empty>Đang mở hội thoại…</Empty>
      )}
      {(problem ?? voice.problem) && (
        <p className={css.problem} role="alert">
          {problem ?? voice.problem}
        </p>
      )}
      <Composer
        running={turn !== undefined}
        call={voice.call && <CallBox voice={voice} call={voice.call} />}
        onTalk={voice.available && !voice.call && !voice.busy ? () => void talk() : undefined}
        onSend={send}
        onStop={stop}
        onError={setProblem}
      />
    </Pane>
  );
}
