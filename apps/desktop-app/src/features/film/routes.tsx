import type { RouteObject } from "react-router";
import { Navigate } from "react-router";
import { FilmLayout } from "./pages/FilmLayout";
import { FilmOverviewPage } from "./pages/FilmOverviewPage";
import { PipelinePage } from "./pages/PipelinePage";
import { StoryPage } from "./pages/StoryPage";
import { ScriptPage } from "./pages/ScriptPage";
import { StoryboardPage } from "./pages/StoryboardPage";
import { CharactersPage } from "./pages/CharactersPage";
import { FilmAssetsPage } from "./pages/FilmAssetsPage";
import { ScenesPage } from "./pages/ScenesPage";
import { ShotsPage } from "./pages/ShotsPage";
import { ShootingPage } from "./pages/ShootingPage";
import { EditPage } from "./pages/EditPage";
import { ReviewPage } from "./pages/ReviewPage";

export const filmRoutes: RouteObject[] = [
  {
    path: "film",
    element: <FilmLayout />,
    children: [
      { index: true, element: <Navigate to="overview" replace /> },
      { path: "overview", element: <FilmOverviewPage /> },
      { path: "pipeline", element: <PipelinePage /> },
      { path: "story", element: <StoryPage /> },
      { path: "script", element: <ScriptPage /> },
      { path: "storyboard", element: <StoryboardPage /> },
      { path: "characters", element: <CharactersPage /> },
      { path: "assets", element: <FilmAssetsPage /> },
      { path: "scenes", element: <ScenesPage /> },
      { path: "shots", element: <ShotsPage /> },
      { path: "shooting", element: <ShootingPage /> },
      { path: "edit", element: <EditPage /> },
      { path: "review", element: <ReviewPage /> },
    ],
  },
];
