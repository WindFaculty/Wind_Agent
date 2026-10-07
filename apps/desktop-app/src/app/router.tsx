import { createHashRouter, Navigate, type RouteObject } from "react-router";
import { DesktopLayout } from "../layouts/DesktopLayout";
import { NotFoundPage } from "./NotFoundPage";
import { overviewRoutes } from "../features/overview/routes";
import { agentRoutes } from "../features/agent/routes";
import { assetsRoutes } from "../features/assets/routes";
import { filmRoutes } from "../features/film/routes";
import { projectsRoutes } from "../features/projects/routes";
import { routerRoutes } from "../features/router/routes";
import { decisionRoutes } from "../features/local-decision/routes";
import { settingsRoutes } from "../features/settings/routes";

/**
 * Route registry. Foundation owns this file; each feature owns its own
 * `features/<f>/routes.tsx`, so adding a page never touches shared code.
 *
 * HashRouter, not BrowserRouter: the packaged app is served from the
 * `tauri://localhost` asset protocol where a deep path has no file behind it.
 * Tests import `appRoutes` and build a memory router from the same tree.
 */
export const appRoutes: RouteObject[] = [
  {
    path: "/",
    element: <DesktopLayout />,
    children: [
      { index: true, element: <Navigate to="/overview" replace /> },
      ...overviewRoutes,
      ...agentRoutes,
      ...assetsRoutes,
      ...filmRoutes,
      ...projectsRoutes,
      ...routerRoutes,
      ...decisionRoutes,
      ...settingsRoutes,
      { path: "*", element: <NotFoundPage /> },
    ],
  },
];

export const router = createHashRouter(appRoutes);
