import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useEffect, useState, type ReactNode } from "react";
import { getMockScene, onMockSceneChange } from "../../shared/ipc/mock";
import { onTransportModeChange } from "../../shared/ipc/transport";
import { dismissToast, useUiState } from "../../shared/state/uiStore";
import { Toaster } from "../../shared/ui";

function makeQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: false,
        staleTime: 10_000,
        refetchOnWindowFocus: false,
      },
    },
  });
}

/**
 * Wires the shared infrastructure once: one query client, one toast host,
 * and invalidation when the transport mode or the mock scenario flips so no
 * page keeps serving stale mock data after a switch.
 */
export function AppProviders({ children }: { children: ReactNode }) {
  const [client] = useState(makeQueryClient);
  const ui = useUiState();

  useEffect(() => {
    const invalidate = () => void client.invalidateQueries();
    const offMode = onTransportModeChange(invalidate);
    const offScene = onMockSceneChange(invalidate);
    return () => {
      offMode();
      offScene();
    };
  }, [client]);

  useEffect(() => {
    // Expose the active scenario for the topbar indicator and E2E selectors.
    document.documentElement.dataset.mockScene = getMockScene().mode;
  }, []);

  return (
    <QueryClientProvider client={client}>
      {children}
      <Toaster toasts={ui.toasts} onDismiss={dismissToast} />
    </QueryClientProvider>
  );
}
