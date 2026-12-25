import { ChevronDown, ChevronUp, Plus, X } from "lucide-react";
import { chatModels, modelOptions, useModelName, type Catalog } from "@/entities/catalog";
import type { AutoModelCondition, AutoModelRule, CallerKind, ModelRef, TaskKind } from "@/shared/api";
import { modelKey } from "@/shared/lib/model";
import { Button, IconButton } from "@/shared/ui/Button";
import { Switch } from "@/shared/ui/Switch";
import type { Change } from "./AutoModelPanel";
import css from "./AutoModel.module.css";
import { isComplete, newCondition, swap } from "./edit";

const KINDS: Record<AutoModelCondition["kind"], string> = {
  caller: "Người gọi là",
  task_kind: "Loại việc là",
  contains: "Nội dung có từ",
  tokens_over: "Số token vượt",
};
const CALLERS: Record<CallerKind, string> = { main: "Agent chính", worker: "Worker", assistant: "Trợ lý ảo" };
const TASKS: Record<TaskKind, string> = {
  chat: "Trò chuyện",
  code: "Viết mã",
  edit: "Sửa file",
  research: "Tìm hiểu",
  browse: "Duyệt web",
};

interface PickProps {
  label: string;
  value: string;
  options: readonly (readonly [string, string])[];
  onChange(value: string): void;
}
const Pick = ({ label, options, onChange, value }: PickProps) => (
  <select aria-label={label} value={value} onChange={(event) => onChange(event.target.value)}>
    {options.map(([key, name]) => (
      <option key={key} value={key}>
        {name}
      </option>
    ))}
  </select>
);

/** Saved when the user leaves the field or presses Enter. */
const Typed = ({ value, onSave, ...props }: { value: string; "aria-label": string; onSave(value: string): void; type?: string; min?: number; placeholder?: string }) => (
  <input
    key={value}
    defaultValue={value}
    onBlur={(event) => event.target.value !== value && onSave(event.target.value)}
    onKeyDown={(event) => event.key === "Enter" && event.currentTarget.blur()}
    {...props}
  />
);

function Value({ when, label, onChange }: { when: AutoModelCondition; label: string; onChange(when: AutoModelCondition): void }) {
  switch (when.kind) {
    case "caller":
      return (
        <Pick
          label={label}
          value={when.caller}
          options={Object.entries(CALLERS)}
          onChange={(caller) => onChange({ kind: "caller", caller: caller as CallerKind })}
        />
      );
    case "task_kind":
      return (
        <Pick
          label={label}
          value={when.task_kind}
          options={Object.entries(TASKS)}
          onChange={(task) => onChange({ kind: "task_kind", task_kind: task as TaskKind })}
        />
      );
    case "contains":
      return (
        <Typed
          aria-label={label}
          placeholder="Từ cần tìm"
          value={when.text}
          onSave={(text) => onChange({ kind: "contains", text: text.trim() })}
        />
      );
    case "tokens_over":
      return (
        <Typed
          aria-label={label}
          type="number"
          min={1}
          value={String(when.tokens)}
          onSave={(tokens) => onChange({ kind: "tokens_over", tokens: Math.max(1, Math.round(Number(tokens)) || 1) })}
        />
      );
  }
}

const TIERS = "";

export function Rules({ catalog, change }: { catalog: Catalog; change: Change }) {
  const nameOf = useModelName();
  const { rules, otherwise } = catalog.auto;
  const models = chatModels(catalog).map(({ provider_id, model_id }): ModelRef => ({ provider_id, model_id }));
  const refs = new Map([...models, ...rules.map((rule) => rule.model_ref)].map((ref) => [modelKey(ref), ref]));
  const edit = (next: (old: AutoModelRule[]) => AutoModelRule[]) =>
    change((auto) => ({ ...auto, rules: next(auto.rules) }));
  const set = (index: number, part: Partial<AutoModelRule>) =>
    edit((old) => old.map((rule, at) => (at === index ? { ...rule, ...part } : rule)));
  const setWhen = (index: number, when: AutoModelCondition) =>
    set(index, { when, ...(!isComplete(when) && { enabled: false }) });
  const [first] = models;

  return (
    <section>
      <p>Xét từ trên xuống, rule khớp đầu tiên được dùng.</p>
      <ol className={css.rules}>
        {rules.map(({ enabled, when, model_ref }, index) => {
          const name = `rule ${index + 1}`;
          return (
            // Rules have no id of their own.
            <li key={index}>
              <b>{index + 1}</b>
              <Pick
                label={`Điều kiện của ${name}`}
                value={when.kind}
                options={Object.entries(KINDS)}
                onChange={(kind) => setWhen(index, newCondition(kind as AutoModelCondition["kind"]))}
              />
              <Value when={when} label={`Giá trị của ${name}`} onChange={(next) => setWhen(index, next)} />
              <span>thì dùng</span>
              <Pick
                label={`Model của ${name}`}
                value={modelKey(model_ref)}
                options={modelOptions(models, model_ref, nameOf)}
                onChange={(key) => {
                  const ref = refs.get(key);
                  if (ref) set(index, { model_ref: ref });
                }}
              />
              <div>
                <IconButton label={`Đưa ${name} lên`} disabled={index === 0} onClick={() => edit((old) => swap(old, index, index - 1))}>
                  <ChevronUp aria-hidden />
                </IconButton>
                <IconButton
                  label={`Đưa ${name} xuống`}
                  disabled={index === rules.length - 1}
                  onClick={() => edit((old) => swap(old, index, index + 1))}
                >
                  <ChevronDown aria-hidden />
                </IconButton>
                <IconButton label={`Xóa ${name}`} onClick={() => edit((old) => old.toSpliced(index, 1))}>
                  <X aria-hidden />
                </IconButton>
                <Switch
                  label={isComplete(when) ? `${enabled ? "Tắt" : "Bật"} ${name}` : `Điền từ cần tìm để bật ${name}`}
                  on={enabled}
                  disabled={!isComplete(when)}
                  onChange={(on) => set(index, { enabled: on })}
                />
              </div>
            </li>
          );
        })}
        <li>
          <b>Các trường hợp còn lại</b>
          <span>thì</span>
          <Pick
            label="Các trường hợp còn lại"
            value={otherwise.kind === "tiers" ? TIERS : modelKey(otherwise.model_ref)}
            options={[
              [TIERS, "Chọn theo sức mạnh"],
              ...modelOptions(models, otherwise.kind === "model" ? otherwise.model_ref : undefined, nameOf),
            ]}
            onChange={(key) => {
              const model_ref = refs.get(key);
              change((auto) => ({ ...auto, otherwise: model_ref ? { kind: "model", model_ref } : { kind: "tiers" } }));
            }}
          />
        </li>
      </ol>
      <Button
        disabled={!first}
        onClick={() => first && edit((old) => [...old, { enabled: true, when: newCondition("task_kind"), model_ref: first }])}
      >
        <Plus aria-hidden />
        Thêm rule
      </Button>
    </section>
  );
}
