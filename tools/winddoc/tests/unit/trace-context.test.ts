import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { analyzeImpact, buildContext, buildTraceReport, loadConfig, validateProject } from '@winddoc/core';

const validConfigPath = path.resolve(import.meta.dirname, '../../fixtures/valid/winddoc.config.json');

describe('Traceability & AI context builder', () => {
  it('separates planned vs executed pass vs stale evidence accurately', () => {
    const loaded = loadConfig(validConfigPath);
    const res = validateProject(loaded.config, loaded.configDir, { sourceRevision: 'test-rev' });

    const req1 = res.trace.rows.find((r) => r.requirementId === 'REQ-AGT-001');
    const req2 = res.trace.rows.find((r) => r.requirementId === 'REQ-AGT-002');
    expect(req1?.verificationStatus).toBe('pass');
    expect(req2?.verificationStatus).toBe('planned');

    // Simulate docHash drift -> stale
    const clonedResolved = structuredClone(res.resolved);
    clonedResolved.snapshot.evidence[0]!.docHash = '0'.repeat(64);
    const staleTrace = buildTraceReport(clonedResolved);
    const staleReq1 = staleTrace.rows.find((r) => r.requirementId === 'REQ-AGT-001');
    expect(staleReq1?.verificationStatus).toBe('stale');
  });

  it('bounds impact depth/limit and respects approvedOnly + token cap in buildContext', () => {
    const loaded = loadConfig(validConfigPath);
    const res = validateProject(loaded.config, loaded.configDir, { sourceRevision: 'test-rev' });

    const impact = analyzeImpact(res.resolved.snapshot, ['MOD-GW-001'], { depth: 2, limit: 10 });
    expect(impact.affected.some((n) => n.id === 'MOD-AGT-001')).toBe(true);

    const ctx = buildContext(res.resolved.snapshot, {
      ids: ['REQ-AGT-001', 'REQ-AGT-002', 'MISSING-ID-999'],
      maxTokens: 500,
      approvedOnly: true,
    });
    expect(ctx.sections.map((s) => s.id)).toEqual(['REQ-AGT-001']);
    expect(ctx.omittedIds).toEqual(['REQ-AGT-002']);
    expect(ctx.unresolvedIds).toEqual(['MISSING-ID-999']);
    expect(ctx.sections[0]!.path).toBe('01-req.html');
    expect(ctx.sections[0]!.revision).toBe(1);
  });
});
