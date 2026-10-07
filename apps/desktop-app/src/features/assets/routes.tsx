import type { RouteObject } from "react-router";
import { AssetsPage } from "./pages/AssetsPage";

export const assetsRoutes: RouteObject[] = [
  { path: "assets", element: <AssetsPage /> },
  { path: "assets/:assetId", element: <AssetsPage /> },
];
