import { useState, type FormEvent } from "react";
import { useSkills } from "@/entities/extension";
import { useClient, type Skill, type SkillSource } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Field } from "@/shared/ui/Field";
import { Switch } from "@/shared/ui/Switch";
import css from "./Settings.module.css";

const SOURCES: Record<SkillSource, string> = {
  workspace_agents: "của dự án này",
  workspace_claude: "của dự án này, trong .claude",
  profile: "của bạn",
  bundled: "có sẵn",
};

/** Result of the job `skill.install.start`, which the contract does not type. */
interface Preview {
  staging_id: string;
  name: string;
  description: string;
  existing: boolean;
  files: { path: string; script: boolean }[];
}

function SkillRow({ skill, workspaceId }: { skill: Skill; workspaceId: string }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [removing, setRemoving] = useState(false);
  const { name, description, source, enabled, shadowed } = skill;
  return (
    <li>
      <div>
        <b>{name}</b> <small>{SOURCES[source]}</small>
        <p title={description}>{description}</p>
        {shadowed && <p>Không dùng tới, vì có skill cùng tên được ưu tiên hơn.</p>}
        {problem && <p role="alert">{problem}</p>}
      </div>
      {source === "profile" &&
        (removing ? (
          <>
            <Button onClick={() => setRemoving(false)}>Giữ lại</Button>
            <Button tone="danger" disabled={busy} onClick={() => void act(() => client.skill.remove({ name }))}>
              Xóa skill
            </Button>
          </>
        ) : (
          <button type="button" data-link onClick={() => setRemoving(true)}>
            Xóa
          </button>
        ))}
      <Switch
        label={`${enabled ? "Tắt" : "Bật"} ${name}`}
        on={enabled}
        disabled={busy}
        onChange={(on) =>
          void act(() => client.skill.enabled.set({ name, source, enabled: on, workspace_id: workspaceId }))
        }
      />
    </li>
  );
}

/** A skill can carry commands, so its files are shown before it is installed. */
function Install() {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [address, setAddress] = useState("");
  const [preview, setPreview] = useState<Preview>();

  const fetch = (event: FormEvent) => {
    event.preventDefault();
    void act(async () => {
      const { job_id } = await client.skill.install.start({ source_url: address.trim() });
      setPreview((await client.job.wait(job_id)) as unknown as Preview);
    });
  };
  const install = async ({ staging_id, existing }: Preview) => {
    if (!(await act(() => client.skill.install.confirm({ staging_id, replace: existing })))) return;
    setPreview(undefined);
    setAddress("");
  };

  const scripts = preview?.files.filter((file) => file.script) ?? [];
  return (
    <section>
      <h3>Cài skill từ địa chỉ</h3>
      {preview ? (
        <>
          <p>
            <b>{preview.name}</b>: {preview.description}
          </p>
          <p>
            Gồm {preview.files.length} file.{" "}
            {scripts.length > 0
              ? `Có ${scripts.length} file chạy lệnh trên máy: ${scripts.map((file) => file.path).join(", ")}.`
              : "Không có file nào chạy lệnh."}
            {preview.existing && " Bản đang có cùng tên sẽ bị thay."}
          </p>
          <div className={css.actions}>
            <Button tone="primary" disabled={busy} onClick={() => void install(preview)}>
              {preview.existing ? "Thay bản đang có" : "Cài skill"}
            </Button>
            <Button onClick={() => setPreview(undefined)}>Không cài</Button>
          </div>
        </>
      ) : (
        <form className={css.inline} onSubmit={fetch}>
          <Field label="Địa chỉ GitHub hoặc file zip">
            <input
              required
              type="url"
              placeholder="https://"
              value={address}
              onChange={(event) => setAddress(event.target.value)}
            />
          </Field>
          <Button type="submit" disabled={busy}>
            {busy ? "Đang tải" : "Xem trước"}
          </Button>
        </form>
      )}
      {problem && <p role="alert">{problem}</p>}
    </section>
  );
}

function List({ workspaceId }: { workspaceId: string }) {
  const state = useSkills(workspaceId);
  if (state.status === "loading") return <p>Đang đọc danh sách skill.</p>;
  if (state.status === "error")
    return (
      <p role="alert">
        Không đọc được danh sách skill: {state.error.message} <Button onClick={state.retry}>Thử lại</Button>
      </p>
    );
  if (state.data.length === 0) return <p>Chưa có skill nào.</p>;
  return (
    <ul className={css.list}>
      {state.data.map((skill) => (
        <SkillRow key={`${skill.source}/${skill.name}`} skill={skill} workspaceId={workspaceId} />
      ))}
    </ul>
  );
}

export function Skills({ workspaceId }: { workspaceId: string | undefined }) {
  const client = useClient();
  if (!client.supports("skill.list")) return <p>Host này chưa có skill.</p>;
  if (workspaceId === undefined) return <p>Mở một dự án để xem skill dùng được trong đó.</p>;
  return (
    <>
      <section>
        <h3>Skill dùng được trong dự án này</h3>
        <List workspaceId={workspaceId} />
      </section>
      {client.supports("skill.install.start") && <Install />}
    </>
  );
}
