import { ApiProvider } from "@/shared/api";
import type { Connection } from "./connection";
import { Shell } from "./shell/Shell";

export const App = ({ client, workspaceId }: Connection) => (
  <ApiProvider client={client}>
    <Shell workspaceId={workspaceId} />
  </ApiProvider>
);
