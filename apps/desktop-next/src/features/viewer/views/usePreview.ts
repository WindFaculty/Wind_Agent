import { useEffect, useState } from "react";
import { openPreview, useClient, type Preview } from "@/shared/api";

/** Address of a project file for an `<iframe>`, asked again when `version` changes. */
export function usePreview(workspaceId: string, path: string, version?: string): { page?: Preview; problem?: string } {
  const client = useClient();
  const [state, setState] = useState<{ page?: Preview; problem?: string }>({});
  useEffect(() => {
    let current = true;
    openPreview(client, { workspace_id: workspaceId, path }).then(
      (page) => current && setState({ page }),
      (error: unknown) => current && setState({ problem: error instanceof Error ? error.message : String(error) }),
    );
    return () => {
      current = false;
    };
  }, [client, workspaceId, path, version]);
  return state;
}
