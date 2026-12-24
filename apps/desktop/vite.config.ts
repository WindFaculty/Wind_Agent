import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import devConfig from "./src-tauri/tauri.dev.conf.json" with { type: "json" };

export default defineConfig({
  base: "./",
  plugins: [react()],
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    // The address in `devUrl` of the same file.
    port: 1420,
    strictPort: true,
    headers: { "Content-Security-Policy": devConfig.app.security.devCsp },
  },
  build: { target: "es2023", assetsInlineLimit: 0 },
});
