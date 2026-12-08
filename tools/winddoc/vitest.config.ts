import { resolve } from 'node:path';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  resolve: {
    alias: {
      '@winddoc/core': resolve(import.meta.dirname, 'packages/core/src/index.ts'),
      '@winddoc/portal': resolve(import.meta.dirname, 'packages/portal/src/index.ts')
    }
  },
  test: {
    include: ['tests/**/*.test.ts'],
    environment: 'node',
    globals: false,
    testTimeout: 30000
  }
});
