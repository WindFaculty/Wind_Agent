import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import devConfig from "./src-tauri/tauri.dev.conf.json" with { type: "json" };

/**
 * Monaco 0.58's ESM entry still makes Vite emit an unreferenced
 * `editorWebWorkerMain-*.js` alongside the real worker. The app never requests
 * it, so keep it out of the production bundle (ADR-G3-007).
 */
function removeStrayEditorWorker(): Plugin {
  return {
    name: "windagent-remove-stray-editor-worker",
    apply: "build",
    generateBundle(_options, bundle) {
      for (const fileName of Object.keys(bundle)) {
        if (/editorWebWorkerMain-.*\.js$/.test(fileName)) delete bundle[fileName];
      }
    },
  };
}

export default defineConfig({
  base: "./",
  define: {
    __WINDAGENT_MOCK__: JSON.stringify(process.env.VITE_WINDAGENT_MOCK === "1"),
  },
  plugins: [react(), removeStrayEditorWorker()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
    headers: {
      "Content-Security-Policy": devConfig.app.security.devCsp,
    },
  },
  build: {
    target: "es2022",
    assetsInlineLimit: 0,
  },
  worker: {
    format: "es",
  },
});
