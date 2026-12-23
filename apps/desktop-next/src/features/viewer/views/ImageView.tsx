import { useEffect, useState } from "react";
import { useClient } from "@/shared/api";
import { baseName } from "@/shared/lib/format";
import { Empty } from "@/shared/ui/Pane";
import css from "../Viewer.module.css";

/** Pictures come from the preview server: `file.read` gives text only. */
export function ImageView({ workspaceId, path }: { workspaceId: string; path: string }) {
  const client = useClient();
  const [state, setState] = useState<{ url?: string; problem?: string }>({});
  useEffect(() => {
    let current = true;
    client.file.preview.open({ workspace_id: workspaceId, path }).then(
      ({ url }) => current && setState({ url }),
      (error: unknown) => current && setState({ problem: error instanceof Error ? error.message : String(error) }),
    );
    return () => {
      current = false;
    };
  }, [client, workspaceId, path]);
  if (state.problem !== undefined) return <Empty>{state.problem}</Empty>;
  if (state.url === undefined) return <Empty>Đang mở ảnh.</Empty>;
  return (
    <div className={css.image}>
      <img src={state.url} alt={baseName(path)} onError={() => setState({ problem: "Không mở được ảnh này." })} />
    </div>
  );
}
