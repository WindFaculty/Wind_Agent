import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./app/App";
import { registerAllMocks } from "./app/bootstrap/mocks";
import "./styles.css";

// Foundation runs on the mock backend. A backend branch wires a feature by
// removing its mock handlers; the command then falls through to Tauri IPC.
registerAllMocks();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
