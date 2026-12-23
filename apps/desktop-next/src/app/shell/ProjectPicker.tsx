import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { useDocs } from "@/entities/document";
import { useClient, type Workspace } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { useNavigation } from "@/shared/navigation";
import { desktop } from "@/shared/platform/desktop";
import { Button } from "@/shared/ui/Button";
import { Field } from "@/shared/ui/Field";
import { Popover, PopoverItem } from "@/shared/ui/Popover";
import { Switch } from "@/shared/ui/Switch";
import css from "./Shell.module.css";

function OpenFolder({ onOpened }: { onOpened(workspace: Workspace): void }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [path, setPath] = useState("");
  const open = async (folder: string) => onOpened(await client.workspace.open({ path: folder }));
  if (desktop) {
    const { pickFolder } = desktop;
    const pick = async () => {
      const folder = await pickFolder();
      if (folder !== null) await open(folder);
    };
    return (
      <div className={css.open}>
        {problem && <p role="alert">{problem}</p>}
        <Button disabled={busy} onClick={() => void act(pick)}>
          Mở thư mục khác
        </Button>
      </div>
    );
  }
  return (
    <form
      className={css.open}
      onSubmit={(event) => {
        event.preventDefault();
        void act(async () => {
          await open(path.trim());
          setPath("");
        });
      }}
    >
      <Field label="Mở thư mục khác">
        <input value={path} placeholder="D:\du-an\cua-hang" onChange={(event) => setPath(event.target.value)} />
      </Field>
      {problem && <p role="alert">{problem}</p>}
      <Button type="submit" disabled={busy || path.trim() === ""}>
        Mở dự án
      </Button>
    </form>
  );
}

/** Whether commands may write in the project. The agent's own edits do not depend on it. */
function CommandWrites({ workspace: { workspace_id, write_grant } }: { workspace: Workspace }) {
  const { workspace } = useClient();
  const { busy, problem, act } = useAction();
  /** Commands that were running when the permission was taken back. */
  const [running, setRunning] = useState(0);
  if (write_grant === "not_applicable") return null;
  const on = write_grant === "granted";
  const change = (next: boolean) =>
    act(async () => {
      if (next) await workspace.write.grant({ workspace_id });
      setRunning(next ? 0 : (await workspace.write.revoke({ workspace_id })).active_runs);
    });
  return (
    <div className={css.writes}>
      <span aria-hidden>Cho lệnh ghi vào thư mục này</span>
      <Switch label="Cho lệnh ghi vào thư mục này" on={on} disabled={busy} onChange={(next) => void change(next)} />
      {!on && <p>Lệnh của agent không ghi được ở đây, và Git Bash bị từ chối. Agent vẫn sửa file bằng công cụ của nó.</p>}
      {!on && running > 0 && <p>Có {running} lệnh đang chạy, chúng có thể lỗi hoặc vẫn ghi tiếp cho tới khi xong.</p>}
      {problem && <p role="alert">{problem}</p>}
    </div>
  );
}

export function ProjectPicker({ workspaces, current }: { workspaces: Workspace[]; current: Workspace | undefined }) {
  const openWorkspace = useNavigation((navigation) => navigation.openWorkspace);
  const clearDocs = useDocs((docs) => docs.clear);
  function open({ workspace_id }: Workspace) {
    if (workspace_id === current?.workspace_id) return;
    // Tabs belong to the project; edits not saved stay and come back with their file.
    clearDocs();
    openWorkspace(workspace_id);
  }
  return (
    <Popover
      trigger={(props) => (
        <button type="button" className={css.project} title={current?.root} {...props}>
          <span>{current?.name ?? "Chọn dự án"}</span>
          <ChevronDown size={16} />
        </button>
      )}
    >
      {(close) => (
        <>
          {workspaces.map((workspace) => (
            <PopoverItem
              key={workspace.workspace_id}
              current={workspace.workspace_id === current?.workspace_id}
              onClick={() => {
                open(workspace);
                close();
              }}
            >
              {workspace.name}
              <span>
                {[
                  `${workspace.session_count} hội thoại`,
                  ...(workspace.running_worker_count > 0 ? [`${workspace.running_worker_count} worker đang làm`] : []),
                ].join(", ")}
              </span>
            </PopoverItem>
          ))}
          {current && <CommandWrites key={current.workspace_id} workspace={current} />}
          <OpenFolder
            onOpened={(workspace) => {
              open(workspace);
              close();
            }}
          />
        </>
      )}
    </Popover>
  );
}
