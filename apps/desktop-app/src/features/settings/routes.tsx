import type { RouteObject } from "react-router";
import { Navigate } from "react-router";
import { SettingsLayout } from "./pages/SettingsLayout";
import { SettingsSectionPage } from "./pages/SettingsSectionPage";

export const settingsRoutes: RouteObject[] = [
  {
    path: "settings",
    element: <SettingsLayout />,
    children: [
      { index: true, element: <Navigate to="general" replace /> },
      { path: ":section", element: <SettingsSectionPage /> },
    ],
  },
];
