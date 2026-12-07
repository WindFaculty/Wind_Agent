import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { loadConfig, validateConfigSchema, validateProject, validateSnapshotSchema } from '@winddoc/core';

const validConfigPath = path.resolve(import.meta.dirname, '../../fixtures/valid/winddoc.config.json');

describe('POC-DOC-002 · Registry & JSON Schema validation', () => {
  it('extracts 6 documents and 24 unique entities from fixtures/valid and passes IR schema', () => {
    const loaded = loadConfig(validConfigPath);
    const res = validateProject(loaded.config, loaded.configDir, { sourceRevision: 'test-rev' });

    expect(res.valid).toBe(true);
    expect(res.errorCount).toBe(0);
    expect(res.resolved.snapshot.documents).toHaveLength(6);
    expect(res.resolved.snapshot.entities).toHaveLength(24);

    const schemaErrors = validateSnapshotSchema(res.resolved.snapshot);
    expect(schemaErrors).toHaveLength(0);
  });

  it('rejects unknown fields in winddoc config schema', () => {
    const errs = validateConfigSchema({
      schemaVersion: '1.0.0',
      rootDir: '.',
      include: ['*.html'],
      exclude: [],
      outDir: './out',
      unexpectedField: true,
    });
    expect(errs.length).toBeGreaterThan(0);
    expect(errs[0]!.code).toBe('WD_CONFIG_SCHEMA_ERROR');
  });
});
