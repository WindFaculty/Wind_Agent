import { Monitor } from "lucide-react";
import { useEffect, useState } from "react";
import { useClient, useImage, type AssistantMode, type AssistantSource, type AssistantStatus } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { SelectField } from "@/shared/ui/Field";
import css from "./Assistant.module.css";

const MODES: readonly (readonly [AssistantMode, string])[] = [
  ["guide", "Chỉ hướng dẫn"],
  ["dry_run", "Chỉ lên kế hoạch"],
  ["background", "Làm ngầm"],
  ["drive", "Dùng chuột, bàn phím"],
];
const OFF = "off";

/** What the assistant sees, how much it may do, and what it is doing. */
export function Work({ status }: { status: AssistantStatus }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [sources, setSources] = useState<AssistantSource[]>([]);
  const { capture, mode, planner_state, planner_detail, tasks } = status;
  const picture = useImage(capture.thumbnail);
  const task = tasks.find((entry) => entry.status === "active");
  const working = planner_state === "planning" || planner_state === "acting";

  const look = () => {
    client.assistant.source.list().then(
      ({ items }) => setSources(items),
      () => {},
    );
  };
  useEffect(look, [client]);

  const options = sources.map(({ target_id, title }) => [target_id, title] as const);
  const current = capture.mode === "off" ? OFF : (capture.target_id ?? OFF);
  // A window that was closed is still named while it is the one shared.
  if (current !== OFF && !options.some(([id]) => id === current)) options.push([current, capture.target_title ?? current]);

  return (
    <section className={css.work}>
      <div className={css.screen}>
        {picture ? <img src={picture} alt={`Đang chia sẻ ${capture.target_title ?? "màn hình"}`} /> : <Monitor aria-hidden />}
      </div>
      <SelectField
        label="Cho trợ lý xem"
        value={current}
        disabled={busy}
        options={[[OFF, "Không chia sẻ"], ...options]}
        onFocus={look}
        onChange={(target_id) => {
          const source = sources.find((entry) => entry.target_id === target_id);
          void act(() => client.assistant.capture.set(source ? { mode: source.kind, target_id } : { mode: OFF }));
        }}
      />
      <SelectField
        label="Quyền điều khiển máy"
        value={mode}
        disabled={busy}
        options={MODES}
        onChange={(next) => void act(() => client.assistant.mode.set({ mode: next as AssistantMode }))}
      />
      {working && (
        <div className={css.doing}>
          <p role="status">{planner_detail ?? task?.title ?? "Đang làm việc bạn nhờ."}</p>
          {client.supports("assistant.task.stop") && (
            <Button tone="danger" disabled={busy} onClick={() => void act(() => client.assistant.task.stop())}>
              Dừng việc
            </Button>
          )}
        </div>
      )}
      {problem && <p role="alert">{problem}</p>}
    </section>
  );
}
