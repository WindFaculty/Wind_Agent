import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  base: "./",
  plugins: [react()],
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  clearScreen: false,
  // 1420 belongs to the old UI, so both can run side by side.
  server: { host: "127.0.0.1", port: 1430, strictPort: true },
  build: { target: "es2023", assetsInlineLimit: 0 },
});
