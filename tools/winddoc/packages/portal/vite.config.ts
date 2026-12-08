import { resolve } from 'node:path';
import { defineConfig } from 'vite';

export default defineConfig({
  build: {
    outDir: 'dist/bundle',
    emptyOutDir: true,
    lib: {
      entry: resolve(import.meta.dirname, 'src/client.ts'),
      name: 'WindDocPortal',
      formats: ['iife'],
      fileName: () => 'portal.js'
    },
    rollupOptions: {
      output: {
        assetFileNames: 'portal[extname]'
      }
    }
  }
});
