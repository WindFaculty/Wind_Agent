import type { RouteObject } from "react-router";
import { ProjectsPage } from "./pages/ProjectsPage";
import { ProjectDetailPage } from "./pages/ProjectDetailPage";

export const projectsRoutes: RouteObject[] = [
  { path: "projects", element: <ProjectsPage /> },
  { path: "projects/:outputId", element: <ProjectDetailPage /> },
];
