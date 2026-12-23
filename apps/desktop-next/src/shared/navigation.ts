import { create } from "zustand";
import { persist } from "zustand/middleware";

export type PageId = "files" | "agent" | "manage" | "machines" | "gateway";

interface Navigation {
  page: PageId;
  /** Conversation shown on the Agent page. */
  sessionId: string | undefined;
  go(page: PageId): void;
  openSession(sessionId: string | undefined): void;
}

/** Where the user is. Anything that points somewhere calls this instead of the page itself. */
export const useNavigation = create<Navigation>()(
  persist(
    (set) => ({
      page: "agent",
      sessionId: undefined,
      go: (page) => set({ page }),
      openSession: (sessionId) => set({ page: "agent", sessionId }),
    }),
    { name: "navigation", partialize: ({ page, sessionId }) => ({ page, sessionId }) },
  ),
);
