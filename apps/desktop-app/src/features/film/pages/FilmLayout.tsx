import { useEffect, useState } from "react";
import { Outlet, useSearchParams } from "react-router";
import type { FilmProjectSummary } from "../../../shared/types/film";
import { useDesktopQuery } from "../../../shared/ipc/client";
import { AsyncBoundary, Icon, Select, TabNav, type IconName, type NavTabItem } from "../../../shared/ui";
import { DEFAULT_FILM_ID, FilmSelectionProvider } from "../state";

interface FilmTab {
  id: string;
  label: string;
  icon: IconName;
}

const FILM_TABS: FilmTab[] = [
  { id: "overview", label: "Overview", icon: "overview" },
  { id: "pipeline", label: "Pipeline", icon: "workflow" },
  { id: "story", label: "Story", icon: "book" },
  { id: "script", label: "Script", icon: "pen" },
  { id: "storyboard", label: "Storyboard", icon: "grid" },
  { id: "characters", label: "Characters", icon: "users" },
  { id: "assets", label: "Assets", icon: "assets" },
  { id: "scenes", label: "Scenes", icon: "layers" },
  { id: "shots", label: "Shots", icon: "camera" },
  { id: "shooting", label: "Shooting", icon: "clapper" },
  { id: "edit", label: "Edit", icon: "video" },
  { id: "review", label: "Review", icon: "check-circle" },
];

/**
 * Full-height Film Studio shell: film selector, twelve-tab navigation and the
 * routed page. The selected film lives in local state and mirrors the `?film=`
 * search param, so a tab link (or a bookmark) keeps the same film selected.
 */
export function FilmLayout() {
  const filmsQuery = useDesktopQuery("film_projects_list", undefined);
  const [params, setParams] = useSearchParams();
  const paramFilm = params.get("film");
  const [filmId, setFilmId] = useState(paramFilm ?? DEFAULT_FILM_ID);

  useEffect(() => {
    if (paramFilm && paramFilm !== filmId) setFilmId(paramFilm);
  }, [paramFilm, filmId]);

  const selectFilm = (next: string) => {
    setFilmId(next);
    setParams(next === DEFAULT_FILM_ID ? {} : { film: next }, { replace: true });
  };

  const tabs: NavTabItem[] = FILM_TABS.map((tab) => ({
    to: `/film/${tab.id}?film=${encodeURIComponent(filmId)}`,
    label: tab.label,
    icon: tab.icon,
  }));

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex flex-wrap items-center gap-3 border-b border-line px-6 py-3">
        <Icon name="film" size={18} className="text-accent" />
        <div className="min-w-0 flex-1">
          <div className="text-[14px] font-semibold text-heading">Film Studio</div>
          <div className="text-[11px] text-muted">Pipeline, story and production for the selected film.</div>
        </div>
        <AsyncBoundary
          query={filmsQuery}
          className="w-72"
          isEmpty={(films: FilmProjectSummary[]) => films.length === 0}
          empty={<span className="text-[11px] text-muted">No film projects</span>}
          skeleton={<div className="h-8 w-full animate-pulse rounded-md bg-surface-3" />}
        >
          {(films: FilmProjectSummary[]) => (
            <Select
              aria-label="Select film"
              value={filmId}
              onChange={(event) => selectFilm(event.target.value)}
              options={films.map((film) => ({
                label: film.episode ? `${film.title} · ${film.episode}` : film.title,
                value: film.id,
              }))}
            />
          )}
        </AsyncBoundary>
      </header>

      <TabNav items={tabs} className="px-6" />

      <div className="min-h-0 flex-1 overflow-hidden">
        <FilmSelectionProvider filmId={filmId}>
          <Outlet />
        </FilmSelectionProvider>
      </div>
    </div>
  );
}
