import { create } from "zustand";
import { persist } from "zustand/middleware";

export type PageId = "files" | "agent" | "manage" | "machines" | "gateway";

interface Navigation {
  page: PageId;
  /** Project on screen; the first one when none was picked. */
  workspaceId: string | undefined;
  /** Conversation shown on the Agent page. */
  sessionId: string | undefined;
  go(page: PageId): void;
  openSession(sessionId: string | undefined): void;
  openWorkspace(workspaceId: string): void;
}

/** Where the user is. Anything that points somewhere calls this instead of the page itself. */
export const useNavigation = create<Navigation>()(
  persist(
    (set) => ({
      page: "agent",
      workspaceId: undefined,
      sessionId: undefined,
      go: (page) => set({ page }),
      openSession: (sessionId) => set({ page: "agent", sessionId }),
      // A conversation belongs to one project.
      openWorkspace: (workspaceId) => set({ workspaceId, sessionId: undefined }),
    }),
    { name: "navigation", partialize: ({ page, workspaceId, sessionId }) => ({ page, workspaceId, sessionId }) },
  ),
);
