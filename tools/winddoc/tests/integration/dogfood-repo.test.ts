import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { loadConfig, validateProject } from '@winddoc/core';

const repoConfigPath = path.resolve(import.meta.dirname, '../../winddoc.config.json');

describe('Dogfooding real WindAgent WindDoc D0/ADR corpus', () => {
  it('validates docs/winddoc/** and docs/adr/ADR-DOC-*.html with zero errors', () => {
    const loaded = loadConfig(repoConfigPath);
    const res = validateProject(loaded.config, loaded.configDir);

    expect(res.errorCount, JSON.stringify(res.diagnostics, null, 2)).toBe(0);
    expect(res.valid).toBe(true);
    expect(res.resolved.snapshot.documents.length).toBeGreaterThanOrEqual(10);
    expect(res.resolved.snapshot.entities.length).toBeGreaterThanOrEqual(50);
  });
});
