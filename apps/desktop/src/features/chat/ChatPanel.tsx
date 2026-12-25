import { useEffect, useMemo, useRef, useState } from "react";
import { useCall } from "@/entities/call";
import { activeTurn, useLoadOlder, useSession } from "@/entities/session";
import { ApiError, useClient, type ContentBlock, type SessionView, type TurnState } from "@/shared/api";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { Empty, Pane, PaneHead } from "@/shared/ui/Pane";
import css from "./ChatPanel.module.css";
import { CallBox } from "./CallBox";
import { Composer } from "./Composer";
import { SessionPicker } from "./SessionPicker";
import { EntryView, QueuedView } from "./Timeline";
import { timeline } from "./entries";
import { newSession, openingNote, PLACES } from "./new-session";
import { unread, type Queued } from "./queue";

const explain = (error: unknown): string => (error instanceof ApiError ? error.message : String(error));

const WAKE_AFTER_MS = 700;

/** How the last turn ended, when it did not simply finish. */
const ENDINGS: Partial<Record<TurnState, string>> = {
  failed: "Lượt này không xong.",
  cancelled: "Bạn đã dừng lượt này.",
  interrupted: "Lượt này bị ngắt giữa chừng. Nhắn tiếp để agent làm nốt.",
};

function Log({ view, waking, queue, onResend }: {
  view: SessionView;
  /** A message waits for the virtual machine to come up. */
  waking: boolean;
  queue: readonly Queued[];
  onResend(content: ContentBlock[]): void;
}) {
  const loadOlder = useLoadOlder();
  const [loading, setLoading] = useState(false);
  const entries = useMemo(() => timeline(view.items), [view.items]);
  const waiting = useMemo(() => unread(queue, view.items), [queue, view.items]);
  const box = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  // Follow new text only while the reader is at the end.
  useEffect(() => {
    if (atEnd.current) box.current?.scrollTo({ top: box.current.scrollHeight });
  }, [entries, waiting]);

  const turn = activeTurn(view);
  const last = view.turns.at(-1);
  const ending = last && ENDINGS[last.state];
  const retry = turn && view.model_call?.state === "retrying" ? view.model_call : undefined;
  const cursor = view.next_cursor;

  async function older() {
    if (cursor === undefined) return;
    // The browser keeps the text being read in place, except when scrolled to the very top.
    if (box.current?.scrollTop === 0) box.current.scrollTop = 1;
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
      {!turn && waking && (
        <p className={css.working} role="status">
          Đang chờ máy ảo sẵn sàng…
        </p>
      )}
      {waiting.map(({ id, turnId, content }) => (
        <QueuedView
          key={id}
          content={content}
          note={turnId === turn?.turn_id ? "Agent đọc sau bước đang làm" : "Agent chưa đọc, lượt đã kết thúc"}
        />
      ))}
      {!turn && waiting.length > 0 && (
        <Button className={css.resend} onClick={() => onResend(waiting.flatMap(({ content }) => content))}>
          Gửi lại
        </Button>
      )}
      {ending !== undefined && (
        <p className={last?.state === "failed" ? css.failed : css.ended}>{last?.error?.message ?? ending}</p>
      )}
    </div>
  );
}

export function ChatPanel({ workspaceId }: { workspaceId: string }) {
  const client = useClient();
  const { sessionId, openSession, adoptSession } = useNavigation();
  const state = useSession(sessionId);
  const [problem, setProblem] = useState<string>();
  /** Why a conversation made here runs on the user's computer after all. */
  const [moved, setMoved] = useState<{ sessionId: string; reason: string }>();
  /** What to say while the host makes the conversation. */
  const [opening, setOpening] = useState<string>();
  const [waking, setWaking] = useState(false);
  const [queue, setQueue] = useState<Queued[]>([]);
  const view = state.status === "ready" ? state.data : undefined;
  const gone = state.status === "error" && state.error.code === "not_found";
  const turn = view && activeTurn(view);
  const voice = useCall(sessionId === undefined ? undefined : { kind: "session", session_id: sessionId });

  useEffect(() => {
    setProblem(undefined);
    setWaking(false);
    setQueue([]);
  }, [sessionId]);

  /** The conversation on screen; the first message or call makes one. */
  async function ensureSession(): Promise<string> {
    if (sessionId !== undefined) return sessionId;
    const { setting } = await client.setting.get();
    setOpening(openingNote(setting));
    try {
      const { session, fallback_reason: reason } = await client.session.create(
        newSession(workspaceId, setting.orchestration.enabled),
      );
      if (reason !== undefined) setMoved({ sessionId: session.session_id, reason });
      adoptSession(workspaceId, session.session_id);
      return session.session_id;
    } finally {
      setOpening(undefined);
    }
  }

  async function talk() {
    setProblem(undefined);
    try {
      await voice.start({ kind: "session", session_id: await ensureSession() });
    } catch (error) {
      setProblem(explain(error));
    }
  }

  /** `false` when the turn ended first and the message needs a turn of its own. */
  async function steer(session_id: string, { items }: SessionView, turn_id: string, content: ContentBlock[]) {
    const id = crypto.randomUUID();
    // Before the call: the history may show the message before the call returns.
    setQueue((list) => [...list, { id, turnId: turn_id, content, after: items.at(-1)?.item_id }]);
    let accepted = false;
    try {
      ({ accepted } = await client.turn.steer({ session_id, turn_id, content }));
    } finally {
      if (!accepted) setQueue((list) => list.filter((queued) => queued.id !== id));
    }
    return accepted;
  }

  async function send(content: ContentBlock[]): Promise<boolean> {
    setProblem(undefined);
    let slow: ReturnType<typeof setTimeout> | undefined;
    try {
      const target = await ensureSession();
      if (view && turn && (await steer(target, view, turn.turn_id, content))) return true;
      // The host answers at once unless the machine was off.
      if (view?.session.execution === "vm") slow = setTimeout(() => setWaking(true), WAKE_AFTER_MS);
      await client.turn.start({ session_id: target, content });
      // A new turn leaves behind what the last one never read.
      setQueue([]);
      return true;
    } catch (error) {
      setProblem(explain(error));
      return false;
    } finally {
      clearTimeout(slow);
      setWaking(false);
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
      <PaneHead title={<SessionPicker workspaceId={workspaceId} current={view?.session} />}>
        {view && <small className={css.place}>{PLACES[view.session.execution]}</small>}
      </PaneHead>
      {moved !== undefined && moved.sessionId === sessionId && (
        <p className={css.moved} role="status">
          {moved.reason}
        </p>
      )}
      {view ? (
        <Log
          key={view.session.session_id}
          view={view}
          waking={waking}
          queue={queue}
          onResend={(content) => void send(content)}
        />
      ) : sessionId === undefined && opening !== undefined ? (
        <Empty>
          <span role="status">{opening}</span>
        </Empty>
      ) : sessionId === undefined ? (
        <Empty>Nói điều bạn muốn làm. Agent chính lập kế hoạch rồi chia việc cho worker.</Empty>
      ) : state.status === "error" ? (
        <Empty>
          {gone ? "Hội thoại này không còn." : state.error.message}
          {gone ? (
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
      {!gone && (
        <Composer
          running={turn !== undefined}
          call={voice.call && <CallBox voice={voice} call={voice.call} />}
          onTalk={voice.available && !voice.call && !voice.busy && opening === undefined ? () => void talk() : undefined}
          onSend={send}
          onStop={stop}
          onError={setProblem}
        />
      )}
    </Pane>
  );
}
