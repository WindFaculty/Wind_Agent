import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { loadConfig, validateProject } from '@winddoc/core';

const validConfigPath = path.resolve(import.meta.dirname, '../../fixtures/valid/winddoc.config.json');
const renameConfigPath = path.resolve(import.meta.dirname, '../../fixtures/rename/winddoc.config.json');

describe('POC-DOC-003 · Resolver, alias redirects, rename regression, and cycles', () => {
  it('resolves aliases and mutual event cycles (emits/consumes) cleanly without false errors', () => {
    const loaded = loadConfig(validConfigPath);
    const res = validateProject(loaded.config, loaded.configDir, { sourceRevision: 'test-rev' });
    expect(res.valid).toBe(true);

    // Alias REQ-AGT-000 -> REQ-AGT-001
    expect(res.resolved.redirects).toEqual([
      {
        alias: 'REQ-AGT-000',
        targetId: 'REQ-AGT-001',
        targetPath: '01-req.html',
        targetAnchor: 'REQ-AGT-001',
      },
    ]);

    // Backlinks populated for MOD-AGT-001 (from REQ-AGT-001 and DES-AGT-001)
    const modBacklinks = res.resolved.backlinks['MOD-AGT-001'] ?? [];
    expect(modBacklinks.some((b) => b.from === 'REQ-AGT-001' && b.inverseRelation === 'allocated-requirement')).toBe(
      true,
    );
  });

  it('retains UID and updates resolved paths when 02-mod.html moves to modules/agent-runtime.html', () => {
    const loaded = loadConfig(renameConfigPath);
    const res = validateProject(loaded.config, loaded.configDir, { sourceRevision: 'test-rev' });
    expect(res.valid).toBe(true);

    const mod = res.resolved.entitiesById.get('MOD-AGT-001');
    expect(mod?.source.path).toBe('modules/agent-runtime.html');

    // Link from 01-req.html -> MOD-AGT-001 now resolves to modules/agent-runtime.html#MOD-AGT-001
    const reqDoc = res.resolved.extractedByPath.get('01-req.html');
    const allocRef = reqDoc?.authoredRefs.find((r) => r.targetRef === 'MOD-AGT-001');
    expect(allocRef).toBeDefined();
    const key = `${allocRef!.source.path}:${allocRef!.source.line}:${allocRef!.source.column}:${allocRef!.targetRef}`;
    expect(res.resolved.resolvedHrefByKey.get(key)).toBe('modules/agent-runtime.html#MOD-AGT-001');
  });
});
