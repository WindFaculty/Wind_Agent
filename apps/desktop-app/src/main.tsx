import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";

const host = document.getElementById("root");
if (!host) {
  throw new Error('index.html is missing <div id="root">');
}

createRoot(host).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
