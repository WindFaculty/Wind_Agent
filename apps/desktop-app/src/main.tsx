import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
// Moved verbatim from `ui/styles.css`. The class names did not change, so the
// stylesheet and the JSX are still one contract -- but now the bundler can see
// it, and a class added to a component without a rule is visible in review.
import "./styles.css";

const host = document.getElementById("root");
if (!host) {
  throw new Error('index.html is missing <div id="root">');
}

createRoot(host).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
