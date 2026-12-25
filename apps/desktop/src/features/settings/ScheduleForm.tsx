import { useState, type FormEvent } from "react";
import { chatModels, modelOptions, useCatalog, useModelName } from "@/entities/catalog";
import { DAYS, newTiming, timingOf, toInput, triggerOf, type Timing } from "@/entities/schedule";
import { useClient, type ModelRef, type Schedule } from "@/shared/api";
import { AUTO, modelKey } from "@/shared/lib/model";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Field, SelectField } from "@/shared/ui/Field";
import { Line } from "./Line";
import css from "./Settings.module.css";

const KINDS: readonly (readonly [Timing["kind"], string])[] = [
  ["clock", "Vào giờ cố định"],
  ["every", "Cách đều nhau"],
  ["once", "Một lần"],
  ["cron", "Biểu thức cron"],
];

function When({ timing, onChange }: { timing: Timing; onChange(change: Partial<Timing>): void }) {
  const { kind, days, time, hours, at, expr } = timing;
  return (
    <div className={css.pair}>
      <SelectField label="Khi nào" value={kind} options={KINDS} onChange={(next) => onChange({ kind: next as Timing["kind"] })} />
      {kind === "clock" && (
        <>
          <SelectField label="Ngày" value={days} options={DAYS} onChange={(next) => onChange({ days: next })} />
          <Field label="Giờ">
            <input required type="time" value={time} onChange={(event) => onChange({ time: event.target.value })} />
          </Field>
        </>
      )}
      {kind === "every" && (
        <Field label="Số giờ giữa hai lần">
          {/* The host takes one minute or more. */}
          <input
            required
            type="number"
            min={1 / 60}
            step="any"
            value={hours}
            onChange={(event) => onChange({ hours: event.target.value })}
          />
        </Field>
      )}
      {kind === "once" && (
        <Field label="Ngày và giờ">
          <input required type="datetime-local" value={at} onChange={(event) => onChange({ at: event.target.value })} />
        </Field>
      )}
      {kind === "cron" && (
        <Field label="Biểu thức: phút, giờ, ngày, tháng, thứ">
          <input required spellCheck={false} value={expr} onChange={(event) => onChange({ expr: event.target.value })} />
        </Field>
      )}
    </div>
  );
}

/** Creates a schedule, or edits `schedule`. */
export function ScheduleForm({ workspaceId, schedule, onDone }: {
  workspaceId: string;
  schedule: Schedule | undefined;
  onDone(): void;
}) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const catalog = useCatalog();
  const nameOf = useModelName();
  const [name, setName] = useState(schedule?.name ?? "");
  const [prompt, setPrompt] = useState(schedule?.prompt ?? "");
  const [model, setModel] = useState<ModelRef>(schedule?.model_ref ?? AUTO);
  const [apart, setApart] = useState(schedule?.isolation !== "shared");
  const [timing, setTiming] = useState(() => {
    const now = Date.now();
    return schedule ? timingOf(schedule.trigger, now) : newTiming(now);
  });
  const models: ModelRef[] = [AUTO, ...(catalog.status === "ready" ? chatModels(catalog.data) : [])];

  const save = async (event: FormEvent) => {
    event.preventDefault();
    const { model_ref: _, ...kept } = schedule
      ? toInput(schedule)
      : { workspace_id: workspaceId, enabled: true, delegate_agents: [], mcp_servers: [], model_ref: undefined };
    const saved = await act(() =>
      client.schedule.upsert({
        schedule: {
          ...kept,
          name: name.trim(),
          prompt: prompt.trim(),
          trigger: triggerOf(timing, schedule?.trigger),
          isolation: apart ? "worktree" : "shared",
          // Without a model the gateway chooses.
          ...(modelKey(model) !== modelKey(AUTO) && {
            model_ref: { provider_id: model.provider_id, model_id: model.model_id },
          }),
        },
        ...(schedule && { expected_revision: schedule.revision }),
      }),
    );
    if (saved) onDone();
  };

  return (
    <section>
      <h3>{schedule ? "Sửa lịch" : "Lịch mới"}</h3>
      <form onSubmit={(event) => void save(event)}>
        <Field label="Tên lịch">
          <input required value={name} placeholder="Kiểm tra dependency" onChange={(event) => setName(event.target.value)} />
        </Field>
        <Field label="Việc giao cho agent">
          <textarea required rows={4} value={prompt} onChange={(event) => setPrompt(event.target.value)} />
        </Field>
        <When timing={timing} onChange={(change) => setTiming((old) => ({ ...old, ...change }))} />
        <SelectField
          label="Model"
          value={modelKey(model)}
          options={modelOptions(models, model, nameOf)}
          onChange={(key) => setModel(models.find((entry) => modelKey(entry) === key) ?? model)}
        />
        <Line label="Làm trong bản sao riêng của dự án" on={apart} onChange={setApart} />
        {problem && <p role="alert">{problem}</p>}
        <div className={css.actions}>
          <Button
            type="submit"
            tone="primary"
            disabled={busy || name.trim() === "" || prompt.trim() === ""}
          >
            {schedule ? "Lưu lịch" : "Tạo lịch"}
          </Button>
          <Button onClick={onDone}>Bỏ qua</Button>
        </div>
      </form>
    </section>
  );
}
