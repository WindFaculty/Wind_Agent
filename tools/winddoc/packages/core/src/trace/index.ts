import type { EvidenceRecord, ResolvedProject, TraceReport, TraceRow } from '../types.js';

export function buildTraceReport(resolved: ResolvedProject): TraceReport {
  const { entities, edges, evidence } = resolved.snapshot;
  const evdById = new Map<string, EvidenceRecord>();
  const evdByTestId = new Map<string, EvidenceRecord[]>();

  for (const ev of evidence) {
    evdById.set(ev.id, ev);
    if (ev.testId) {
      const list = evdByTestId.get(ev.testId) ?? [];
      list.push(ev);
      evdByTestId.set(ev.testId, list);
    }
  }

  const reqs = entities.filter((e) => e.id.startsWith('REQ-') || e.id.startsWith('NFR-'));
  const rows: TraceRow[] = [];

  let approvedRequirements = 0;
  let designCoveredApproved = 0;
  let plannedVerified = 0;
  let executedPassed = 0;
  let staleCount = 0;
  let failedCount = 0;

  for (const req of reqs) {
    const outgoing = edges.filter((e) => e.from === req.id);
    const modules = outgoing.filter((e) => e.relation === 'allocated-to').map((e) => e.to).sort();
    const designs = outgoing.filter((e) => e.relation === 'specified-by').map((e) => e.to).sort();
    const testCases = outgoing.filter((e) => e.relation === 'verified-by').map((e) => e.to).sort();

    if (req.status === 'approved') {
      approvedRequirements++;
      const hasApprovedDesign = designs.some((dId) => resolved.entitiesById.get(dId)?.status === 'approved');
      if (hasApprovedDesign) designCoveredApproved++;
    }

    if (testCases.length > 0) plannedVerified++;

    const linkedEvidence: EvidenceRecord[] = [];
    for (const tcId of testCases) {
      const tcEvdIds = edges
        .filter((e) => e.from === tcId && e.relation === 'evidenced-by')
        .map((e) => e.to);
      for (const eid of tcEvdIds) {
        const rec = evdById.get(eid);
        if (rec) linkedEvidence.push(rec);
      }
      for (const rec of evdByTestId.get(tcId) ?? []) {
        if (!linkedEvidence.some((x) => x.id === rec.id)) {
          linkedEvidence.push(rec);
        }
      }
    }

    let verificationStatus: TraceRow['verificationStatus'] = 'planned';
    if (testCases.length > 0 && linkedEvidence.length > 0) {
      const hasFailOrError = linkedEvidence.some((e) => e.result === 'fail' || e.result === 'error');
      const hasSkipped = linkedEvidence.some((e) => e.result === 'skipped');
      const allPass = linkedEvidence.every((e) => e.result === 'pass' && e.codeCommit.trim().length > 0);
      const anyStale = linkedEvidence.some(
        (e) => e.docHash.trim().length > 0 && e.docHash !== req.hash && e.docHash !== resolved.documentsById.get(req.documentId)?.hash,
      );

      if (hasFailOrError) {
        verificationStatus = 'fail';
        failedCount++;
      } else if (anyStale) {
        verificationStatus = 'stale';
        staleCount++;
      } else if (allPass && !hasSkipped) {
        verificationStatus = 'pass';
        executedPassed++;
      } else {
        verificationStatus = 'planned';
      }
    }

    rows.push({
      requirementId: req.id,
      title: req.title,
      status: req.status,
      modules,
      designs,
      testCases,
      evidenceIds: linkedEvidence.map((e) => e.id).sort(),
      verificationStatus,
    });
  }

  return {
    summary: {
      totalRequirements: reqs.length,
      approvedRequirements,
      designCoveredApproved,
      plannedVerified,
      executedPassed,
      staleCount,
      failedCount,
    },
    rows,
  };
}
