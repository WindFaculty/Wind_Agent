import { MousePointer2, Terminal } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { isCommand, isRunning } from "@/entities/machine";
import { useClient, type VmActivity } from "@/shared/api";
import { cx } from "@/shared/lib/cx";
import { formatTimeSeconds } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { PaneHead } from "@/shared/ui/Pane";
import { Segmented } from "@/shared/ui/Segmented";
import { State } from "@/shared/ui/State";
import css from "./MachineActivity.module.css";

const REFRESH_MS = 2000;

/** The end of what a command printed, read again while it runs. */
function Output({ vmId, execId, running }: { vmId: string; execId: string; running: boolean }) {
  const { vm } = useClient();
  const [state, setState] = useState<{ text?: string; cut?: boolean; error?: string }>({});
  useEffect(() => {
    const abort = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      try {
        const { output } = await vm.exec.output({ vm_id: vmId, exec_id: execId }, { signal: abort.signal });
        setState({ text: output.text, cut: output.truncated });
      } catch (error) {
        if (abort.signal.aborted) return;
        setState((old) => ({ ...old, error: error instanceof Error ? error.message : String(error) }));
      }
      if (running && !abort.signal.aborted) timer = setTimeout(() => void read(), REFRESH_MS);
    };
    void read();
    return () => {
      abort.abort();
      clearTimeout(timer);
    };
  }, [vm, vmId, execId, running]);
  return (
    <pre className={css.output}>
      {state.cut && "(chỉ hiện phần cuối)\n"}
      {state.text ?? (state.error ? "" : "Đang đọc kết quả…")}
      {state.error && `Không đọc được kết quả: ${state.error}`}
    </pre>
  );
}

function StopCommand({ vmId, execId }: { vmId: string; execId: string }) {
  const { vm } = useClient();
  const { busy, problem, act } = useAction();
  return (
    <>
      <Button tone="danger" disabled={busy} onClick={() => void act(() => vm.exec.cancel({ vm_id: vmId, exec_id: execId }))}>
        Chỉ dừng lệnh này
      </Button>
      {problem && <p role="alert">{problem}</p>}
    </>
  );
}

type Kind = "all" | "gui" | "command";

export function ActivityLog({ vmId, list, index, showWorker, onPick }: {
  vmId: string;
  /** Oldest first, as the replay counts it. */
  list: VmActivity[];
  index: number;
  /** Name who did it, when the list mixes several workers. */
  showWorker: boolean;
  onPick(index: number): void;
}) {
  const [kind, setKind] = useState<Kind>("all");
  const current = useRef<HTMLLIElement>(null);
  useEffect(() => {
    // No implicit return: newer browsers return a promise, which React would call as a cleanup.
    void current.current?.scrollIntoView({ block: "nearest" });
  }, [index]);
  const commands = list.filter(isCommand).length;
  const rows = list
    .map((entry, at) => ({ entry, at }))
    .filter(({ entry }) => kind === "all" || (kind === "command") === isCommand(entry))
    .toReversed();
  return (
    <>
      <PaneHead title="Nhật ký">
        <Segmented
          label="Loại thao tác"
          value={kind}
          options={[
            ["all", `Tất cả ${list.length}`],
            ["gui", `Giao diện ${list.length - commands}`],
            ["command", `Lệnh ${commands}`],
          ]}
          onChange={setKind}
        />
      </PaneHead>
      <ol className={css.log}>
        {rows.length === 0 && <li className={css.none}>Chưa có gì.</li>}
        {rows.map(({ entry, at }) => {
          const command = isCommand(entry);
          const running = isRunning(entry);
          const Icon = command ? Terminal : MousePointer2;
          const open = at === index;
          return (
            <li key={entry.activity_id} ref={open ? current : undefined}>
              <button type="button" className={css.entry} aria-current={open || undefined} onClick={() => onPick(at)}>
                <time>{formatTimeSeconds(entry.at_ms)}</time>
                <Icon size={15} aria-label={command ? "Lệnh" : "Giao diện"} />
                <span className={cx(command && css.command)}>
                  {command ? (entry.text ?? entry.summary) : entry.summary}
                  {showWorker && entry.worker !== undefined && <small>{entry.worker}</small>}
                </span>
                {running ? (
                  <State tone="run">Đang chạy</State>
                ) : (
                  entry.ok === false && <State tone="stop">Có lỗi</State>
                )}
              </button>
              {command && entry.exec_id !== undefined && open && (
                <div className={css.under}>
                  <Output vmId={vmId} execId={entry.exec_id} running={running} />
                  {running && <StopCommand vmId={vmId} execId={entry.exec_id} />}
                </div>
              )}
            </li>
          );
        })}
      </ol>
    </>
  );
}
