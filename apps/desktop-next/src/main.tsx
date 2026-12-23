import "@fontsource-variable/jetbrains-mono";
import "@fontsource-variable/lexend";
import "@/shared/styles/tokens.css";
import "@/shared/styles/base.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "@/app/App";
import { connect } from "@/app/connection";

const root = document.getElementById("root");
if (!root) throw new Error("Thiếu phần tử #root");

try {
  const connection = await connect();
  createRoot(root).render(
    <StrictMode>
      <App {...connection} />
    </StrictMode>,
  );
} catch (error) {
  root.textContent = `Không mở được Wind Agent: ${error instanceof Error ? error.message : String(error)}`;
}
