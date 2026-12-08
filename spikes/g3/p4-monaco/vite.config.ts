import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  build: {
    target: "es2022",
    // Emit every font/image as a real file instead of an inline data: URL.
    assetsInlineLimit: 0,
  },
  worker: { format: "es" },
});
