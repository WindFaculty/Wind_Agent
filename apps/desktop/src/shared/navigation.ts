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
  /** Puts a conversation just made in the empty chat, without leaving the page the user went to meanwhile. */
  adoptSession(workspaceId: string, sessionId: string): void;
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
      adoptSession: (workspaceId, sessionId) =>
        set((now) => ((now.workspaceId ?? workspaceId) === workspaceId && now.sessionId === undefined ? { sessionId } : {})),
      // A conversation belongs to one project.
      openWorkspace: (workspaceId) => set({ workspaceId, sessionId: undefined }),
    }),
    { name: "navigation", partialize: ({ page, workspaceId, sessionId }) => ({ page, workspaceId, sessionId }) },
  ),
);
