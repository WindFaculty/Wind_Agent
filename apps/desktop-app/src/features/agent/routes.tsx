import type { RouteObject } from "react-router";
import { AgentWorkspacePage } from "./pages/AgentWorkspacePage";

export const agentRoutes: RouteObject[] = [
  { path: "agent", element: <AgentWorkspacePage /> },
  { path: "agent/:sessionId", element: <AgentWorkspacePage /> },
];
