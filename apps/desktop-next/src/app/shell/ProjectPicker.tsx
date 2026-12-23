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
