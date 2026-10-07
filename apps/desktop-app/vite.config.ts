/// <reference types="vitest/config" />
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// The Vite root is `apps/desktop-app` itself, not `ui/`. `tauri.conf.json`
// resolves `build.frontendDist` relative to the directory that file lives in
// (tauri-codegen `context.rs`), so the output must land in
// `apps/desktop-app/dist`. Moving the root one level down builds one level off.
//
// `emptyOutDir` is left at its default `true` on purpose: it only ever clears
// the directory named above, which is why the Vite root must never be the repo
// root -- the repo root's `dist/` holds the release bundle (`dist/wind.exe`,
// `dist/install.ps1`) and emptying it would delete that.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  build: {
    outDir: "dist",
    emptyOutDir: true,
    sourcemap: false,
  },
  server: {
    // `strictPort` so a silent fallback to 5174 cannot leave `tauri dev`
    // pointing at a port nothing is serving.
    port: 5173,
    strictPort: true,
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
