import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import devConfig from "./src-tauri/tauri.dev.conf.json" with { type: "json" };

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
    headers: {
      "Content-Security-Policy": devConfig.app.security.devCsp,
    },
  },
});
