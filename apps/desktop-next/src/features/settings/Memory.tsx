import { useState, type FormEvent } from "react";
import { useMemory } from "@/entities/memory";
import { useSetting } from "@/entities/setting";
import { useClient, type MemoryEntry, type MemoryScope } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Field, SelectField } from "@/shared/ui/Field";
import { Line } from "./Line";
import { Removal } from "./Removal";
import css from "./Settings.module.css";
import { Upkeep } from "./Upkeep";

const SCOPES: readonly (readonly [MemoryScope, string])[] = [
  ["workspace", "Dự án này"],
  ["user", "Mọi dự án"],
];

function Entry({ entry, workspaceId, onChanged }: { entry: MemoryEntry; workspaceId: string; onChanged(): void }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [draft, setDraft] = useState<string>();
  const { memory_id, scope, text, evidence, revision: expected_revision } = entry;
  const target = { memory_id, scope, expected_revision, ...(scope === "workspace" && { workspace_id: workspaceId }) };
  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!(await act(() => client.memory.update({ ...target, text: draft?.trim() ?? text })))) return;
    setDraft(undefined);
    onChanged();
  };
  const remove = async () => {
    if (await act(() => client.memory.delete(target))) onChanged();
  };
  return (
    <li>
      {draft === undefined ? (
        <div>
          <p className={css.note} title={evidence}>
            {text}
          </p>
          {problem && <p role="alert">{problem}</p>}
          <div className={css.links}>
            {entry.is_new && <span>Mới</span>}
            <button type="button" data-link onClick={() => setDraft(text)}>
              Sửa
            </button>
            <Removal question="Xóa ghi nhớ này?" busy={busy} onRemove={() => void remove()} />
          </div>
        </div>
      ) : (
        <form onSubmit={(event) => void save(event)}>
          <Field label="Nội dung">
            <textarea required rows={3} value={draft} onChange={(event) => setDraft(event.target.value)} />
          </Field>
          {problem && <p role="alert">{problem}</p>}
          <div className={css.actions}>
            <Button type="submit" tone="primary" disabled={busy || draft.trim() === ""}>
              Lưu
            </Button>
            <Button onClick={() => setDraft(undefined)}>Bỏ thay đổi</Button>
          </div>
        </form>
      )}
    </li>
  );
}

function Add({ workspaceId, onChanged }: { workspaceId: string; onChanged(): void }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [text, setText] = useState("");
  const [scope, setScope] = useState<MemoryScope>("workspace");
  const add = async (event: FormEvent) => {
    event.preventDefault();
    const place = scope === "workspace" ? { workspace_id: workspaceId } : {};
    if (!(await act(() => client.memory.update({ scope, text: text.trim(), ...place })))) return;
    setText("");
    onChanged();
  };
  return (
    <section>
      <h3>Thêm ghi nhớ</h3>
      <form onSubmit={(event) => void add(event)}>
        <Field label="Điều agent cần nhớ">
          <textarea
            required
            rows={2}
            placeholder="Chạy test bằng bun, không dùng npm."
            value={text}
            onChange={(event) => setText(event.target.value)}
          />
        </Field>
        <SelectField label="Dùng cho" value={scope} options={SCOPES} onChange={(value) => setScope(value as MemoryScope)} />
        {problem && <p role="alert">{problem}</p>}
        <div className={css.actions}>
          <Button type="submit" tone="primary" disabled={busy || text.trim() === ""}>
            Thêm ghi nhớ
          </Button>
        </div>
      </form>
    </section>
  );
}

function Notes({ workspaceId }: { workspaceId: string }) {
  const { setting, problem: unsaved, save } = useSetting();
  const { memory, problem, reload } = useMemory(workspaceId);
  const changed = () => void reload();
  return (
    <>
      <section>
        {setting && (
          <Line
            label="Agent tự ghi nhớ sau mỗi hội thoại"
            on={setting.memory.enabled}
            onChange={(enabled) => void save((old) => ({ memory: { ...old.memory, enabled } }))}
          />
        )}
        {unsaved && <p role="alert">Chưa lưu được: {unsaved}</p>}
        {problem && (
          <p role="alert">
            Không đọc được ghi nhớ: {problem} <Button onClick={changed}>Thử lại</Button>
          </p>
        )}
        {!memory && !problem && <p>Đang đọc ghi nhớ.</p>}
      </section>
      {memory &&
        SCOPES.map(([scope, title]) => {
          const entries = memory.entries.filter((entry) => entry.scope === scope);
          return (
            <section key={scope}>
              <h3>{title}</h3>
              {entries.length === 0 && <p>Chưa có ghi nhớ nào.</p>}
              <ul className={css.list}>
                {entries.map((entry) => (
                  <Entry key={entry.memory_id} entry={entry} workspaceId={workspaceId} onChanged={changed} />
                ))}
              </ul>
            </section>
          );
        })}
      <Add workspaceId={workspaceId} onChanged={changed} />
      {memory && <Upkeep reports={memory.reports} workspaceId={workspaceId} onChanged={changed} />}
    </>
  );
}

export function Memory({ workspaceId }: { workspaceId: string | undefined }) {
  const client = useClient();
  if (!client.supports("memory.list")) return <p>Host này chưa có bộ nhớ.</p>;
  if (workspaceId === undefined) return <p>Mở một dự án để xem những gì agent đã ghi nhớ.</p>;
  return <Notes key={workspaceId} workspaceId={workspaceId} />;
}
