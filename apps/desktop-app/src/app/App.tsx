import { RouterProvider } from "react-router";
import { router } from "./router";
import { AppProviders } from "./providers/AppProviders";
import { applyTheme } from "../shared/state/uiStore";
import { useEffect } from "react";

export default function App() {
  useEffect(() => {
    // Reflect the persisted theme on the document before first paint.
    applyTheme(document.documentElement.classList.contains("light") ? "light" : "dark");
  }, []);

  return (
    <AppProviders>
      <RouterProvider router={router} />
    </AppProviders>
  );
}
