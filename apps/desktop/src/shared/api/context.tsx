import type { Client, MethodName } from "@windagent/api-client";
import { createContext, useContext, type ReactNode } from "react";

const ClientContext = createContext<Client | undefined>(undefined);

export function ApiProvider({ client, children }: { client: Client; children: ReactNode }) {
  return <ClientContext value={client}>{children}</ClientContext>;
}

export function useClient(): Client {
  const client = useContext(ClientContext);
  if (!client) throw new Error("useClient cần nằm trong ApiProvider");
  return client;
}

/** Hide a feature when the connected host does not serve its method. */
export const useSupports = (method: MethodName): boolean => useClient().supports(method);
