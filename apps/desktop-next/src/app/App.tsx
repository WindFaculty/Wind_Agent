import { ApiProvider, type Client } from "@/shared/api";
import { Shell } from "./shell/Shell";

export const App = ({ client }: { client: Client }) => (
  <ApiProvider client={client}>
    <Shell />
  </ApiProvider>
);
