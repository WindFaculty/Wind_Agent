import type { RouteObject } from "react-router";
import { Navigate } from "react-router";
import { RouterLayout } from "./pages/RouterLayout";
import { RouterDashboardPage } from "./pages/RouterDashboardPage";
import { ProvidersPage } from "./pages/ProvidersPage";
import { ProviderDetailPage } from "./pages/ProviderDetailPage";
import { RequestsPage } from "./pages/RequestsPage";
import { UsagePage } from "./pages/UsagePage";
import { HealthPage } from "./pages/HealthPage";

export const routerRoutes: RouteObject[] = [
  {
    path: "router",
    element: <RouterLayout />,
    children: [
      { index: true, element: <Navigate to="dashboard" replace /> },
      { path: "dashboard", element: <RouterDashboardPage /> },
      { path: "providers", element: <ProvidersPage /> },
      { path: "providers/:providerId", element: <ProviderDetailPage /> },
      { path: "requests", element: <RequestsPage /> },
      { path: "usage", element: <UsagePage /> },
      { path: "health", element: <HealthPage /> },
    ],
  },
];
