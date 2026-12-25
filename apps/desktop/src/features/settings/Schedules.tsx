import { useState } from "react";
import { describeTrigger, formatMoment, toInput, useSchedules } from "@/entities/schedule";
import { useSetting } from "@/entities/setting";
import { useClient, type Run, type RunState, type Schedule } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { useNavigation } from "@/shared/navigation";
import { Button } from "@/shared/ui/Button";
import { State, type Tone } from "@/shared/ui/State";
import { Switch } from "@/shared/ui/Switch";
import { Line } from "./Line";
import { Removal } from "./Removal";
import { ScheduleForm } from "./ScheduleForm";
import css from "./Settings.module.css";

const OUTCOMES: Record<RunState, readonly [string, Tone]> = {
  queued: ["Đang chờ", "idle"],
  running: ["Đang chạy", "run"],
  needs_approval: ["Chờ bạn cho phép", "need"],
  done: ["Lần trước xong", "done"],
  failed: ["Lần trước lỗi", "stop"],
  cancelled: ["Lần trước bị dừng", "idle"],
  interrupted: ["Lần trước bị ngắt", "stop"],
};

function ScheduleRow({ schedule, run, onEdit, onClose }: {
  schedule: Schedule;
  /** The latest one. */
  run: Run | undefined;
  onEdit(): void;
  onClose(): void;
}) {
  const openSession = useNavigation((navigation) => navigation.openSession);
  const client = useClient();
  const { busy, problem, act } = useAction();
  const { schedule_id, name, trigger, paused, enabled, last_outcome, last_run_at_ms, next_run_at_ms, revision } = schedule;
  const on = enabled && !paused;
  const turn = async (next: boolean) => {
    if (next && !enabled)
      await client.schedule.upsert({ schedule: { ...toInput(schedule), enabled: true }, expected_revision: revision });
    if (paused === next) await client.schedule.pause({ schedule_id, paused: !next });
  };
  const state = run?.state ?? last_outcome;
  const outcome = state && OUTCOMES[state];
  const session = run?.session_id;
  return (
    <li>
      <div>
        <b>{name}</b> {outcome && <State tone={outcome[1]}>{outcome[0]}</State>}
        <p>
          {describeTrigger(trigger)}
          {on && next_run_at_ms !== undefined && `. Lần tới: ${formatMoment(next_run_at_ms)}`}
          {last_run_at_ms !== undefined && `. Lần gần nhất: ${formatMoment(last_run_at_ms)}`}
        </p>
        {schedule.warnings.map((warning) => (
          <p key={warning}>{warning}</p>
        ))}
        {run?.error !== undefined && <p role="alert">{run.error}</p>}
        {problem && <p role="alert">{problem}</p>}
        <div className={css.links}>
          {session !== undefined && (
            <button
              type="button"
              data-link
              onClick={() => {
                openSession(session);
                onClose();
              }}
            >
              Xem hội thoại
            </button>
          )}
          <button type="button" data-link disabled={busy} onClick={() => void act(() => client.schedule.run_now({ schedule_id }))}>
            Chạy ngay
          </button>
          <button type="button" data-link onClick={onEdit}>
            Sửa
          </button>
          <Removal
            question={`Xóa lịch ${name}?`}
            busy={busy}
            onRemove={() => void act(() => client.schedule.remove({ schedule_id }))}
          />
        </div>
      </div>
      <Switch
        label={`${on ? "Tạm dừng" : "Bật"} lịch ${name}`}
        on={on}
        disabled={busy}
        onChange={(next) => void act(() => turn(next))}
      />
    </li>
  );
}

function Background() {
  const { setting, problem, save } = useSetting();
  if (!setting) return null;
  const { background, tray } = setting;
  return (
    <section>
      <h3>Chạy nền</h3>
      <Line
        label="Cho lịch tự chạy"
        on={background.enabled}
        onChange={(enabled) => void save((old) => ({ background: { ...old.background, enabled } }))}
      />
      <Line
        label="Đóng cửa sổ thì app vẫn chạy ở khay hệ thống"
        on={tray.close_to_tray}
        onChange={(close_to_tray) => void save((old) => ({ tray: { ...old.tray, close_to_tray } }))}
      />
      <Line
        label="Mở app khi đăng nhập Windows"
        on={tray.autostart}
        onChange={(autostart) => void save((old) => ({ tray: { ...old.tray, autostart } }))}
      />
      <p>Lịch chỉ chạy khi app đang mở, kể cả khi cửa sổ đã ẩn xuống khay.</p>
      {problem && <p role="alert">Chưa lưu được: {problem}</p>}
    </section>
  );
}

function List({ workspaceId, onClose }: { workspaceId: string; onClose(): void }) {
  const state = useSchedules(workspaceId);
  /** Id of the schedule on the form; `null` for a new one. */
  const [editing, setEditing] = useState<string | null>();
  // A run changes the revision, so the form saves over the schedule as it is now.
  const edited = state.status === "ready" ? state.data.schedules.find(({ schedule_id }) => schedule_id === editing) : undefined;
  if (editing === null || edited)
    return <ScheduleForm workspaceId={workspaceId} schedule={edited} onDone={() => setEditing(undefined)} />;
  return (
    <section>
      <h3>Lịch của dự án này</h3>
      {state.status === "loading" && <p>Đang đọc danh sách lịch.</p>}
      {state.status === "error" && (
        <p role="alert">
          Không đọc được danh sách lịch: {state.error.message} <Button onClick={state.retry}>Thử lại</Button>
        </p>
      )}
      {state.status === "ready" && (
        <>
          {state.data.schedules.length === 0 && <p>Chưa có lịch nào. Tạo lịch để agent tự làm một việc vào giờ bạn chọn.</p>}
          <ul className={css.list}>
            {state.data.schedules.map((schedule) => (
              <ScheduleRow
                key={schedule.schedule_id}
                schedule={schedule}
                run={state.data.runs[schedule.schedule_id]}
                onEdit={() => setEditing(schedule.schedule_id)}
                onClose={onClose}
              />
            ))}
          </ul>
        </>
      )}
      <div className={css.actions}>
        <Button tone="primary" onClick={() => setEditing(null)}>
          Tạo lịch
        </Button>
      </div>
    </section>
  );
}

export function Schedules({ workspaceId, onClose }: { workspaceId: string | undefined; onClose(): void }) {
  const client = useClient();
  if (!client.supports("schedule.list")) return <p>Host này chưa có lịch chạy.</p>;
  return (
    <>
      {workspaceId === undefined ? (
        <p>Mở một dự án để xem lịch của dự án đó.</p>
      ) : (
        <List key={workspaceId} workspaceId={workspaceId} onClose={onClose} />
      )}
      <Background />
    </>
  );
}
