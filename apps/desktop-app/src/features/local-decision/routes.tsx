import type { RouteObject } from "react-router";
import { Navigate } from "react-router";
import { DecisionLayout } from "./pages/DecisionLayout";
import { DecisionOverviewPage } from "./pages/DecisionOverviewPage";
import { DecisionsPage } from "./pages/DecisionsPage";
import { DecisionLogsPage } from "./pages/DecisionLogsPage";
import { PerformancePage } from "./pages/PerformancePage";
import { RuntimePage } from "./pages/RuntimePage";
import { BenchmarksPage } from "./pages/BenchmarksPage";

export const decisionRoutes: RouteObject[] = [
  {
    path: "local-decision",
    element: <DecisionLayout />,
    children: [
      { index: true, element: <Navigate to="overview" replace /> },
      { path: "overview", element: <DecisionOverviewPage /> },
      { path: "decisions", element: <DecisionsPage /> },
      { path: "logs", element: <DecisionLogsPage /> },
      { path: "performance", element: <PerformancePage /> },
      { path: "runtime", element: <RuntimePage /> },
      { path: "benchmarks", element: <BenchmarksPage /> },
    ],
  },
];
