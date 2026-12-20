import { createRoot } from "react-dom/client";
import App from "./app/App";
import { AppErrorBoundary } from "./app/AppErrorBoundary";
import "./styles/tokens.css";
import "./style.css";
import "./styles/shell.css";
import "./styles/session.css";
import "./styles/welcome.css";
import "./styles/models.css";
import "./styles/select.css";

createRoot(document.getElementById("root")!).render(
  <AppErrorBoundary><App /></AppErrorBoundary>,
);
