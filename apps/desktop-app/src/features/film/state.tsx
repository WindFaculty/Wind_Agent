/**
 * Film Studio shared state.
 *
 * The selected film lives here, not in each page: `FilmLayout` owns the
 * selector and provides the id through context, so the twelve tab pages never
 * re-query `film_projects_list` to learn what is selected (`OWNERSHIP.md`
 * section 4: server data in React Query, feature-local state in the feature).
 */
import { createContext, useContext, type ReactNode } from "react";

export const DEFAULT_FILM_ID = "film-otr-001";

export interface DirectorAgent {
  id: string;
  name: string;
  role: string;
}

/**
 * The agents a stage may be assigned to. Canon subagents of `sess-a1b2c3`
 * (`OWNERSHIP.md` section 3) plus the main director session.
 */
export const DirectorAgentRegistry: DirectorAgent[] = [
  { id: "sess-a1b2c3", name: "Film Director", role: "Orchestrator" },
  { id: "sub-writer", name: "Writer", role: "Story · Script" },
  { id: "sub-storyboard", name: "Storyboarder", role: "Storyboard · Panels" },
  { id: "sub-asset", name: "Asset Wrangler", role: "Assets · Registry" },
  { id: "sub-unreal", name: "Unreal Tech", role: "Scene setup · Shooting" },
];

const FilmSelectionContext = createContext<string>(DEFAULT_FILM_ID);

export function FilmSelectionProvider({ filmId, children }: { filmId: string; children: ReactNode }) {
  return <FilmSelectionContext.Provider value={filmId}>{children}</FilmSelectionContext.Provider>;
}

/** The film selected in the layout header; every tab page reads this. */
export function useFilmSelection(): string {
  return useContext(FilmSelectionContext);
}
