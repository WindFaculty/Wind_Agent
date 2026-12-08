import fs from 'node:fs';
import path from 'node:path';
import { RELATION_RULES } from '../constants.js';
import { isPathWithinRoot, toPosixPath } from '../discover/index.js';
import { validateSnapshotSchema } from '../registry/index.js';
import type {
  Diagnostic,
  EdgeRecord,
  LifecycleStatus,
  ParsedDocument,
  RelationName,
  ResolvedProject,
  WindDocConfig,
} from '../types.js';

function detectCyclesForRelation(edges: EdgeRecord[], relation: RelationName): Diagnostic[] {
  const diagnostics: Diagnostic[] = [];
  const adj = new Map<string, EdgeRecord[]>();
  const nodes = new Set<string>();

  for (const edge of edges) {
    if (edge.relation !== relation) continue;
    nodes.add(edge.from);
    nodes.add(edge.to);
    const list = adj.get(edge.from) ?? [];
    list.push(edge);
    adj.set(edge.from, list);
  }

  const state = new Map<string, 0 | 1 | 2>(); // 0=unvisited, 1=visiting, 2=done
  const reportedCycles = new Set<string>();

  function dfs(u: string, trail: string[]): void {
    state.set(u, 1);
    for (const edge of adj.get(u) ?? []) {
      const v = edge.to;
      const st = state.get(v) ?? 0;
      if (st === 1) {
        const idx = trail.indexOf(v);
        const cycle = [...trail.slice(idx >= 0 ? idx : 0), v];
        const sig = `${relation}:${cycle.join('->')}`;
        if (!reportedCycles.has(sig)) {
          reportedCycles.add(sig);
          diagnostics.push({
            code: 'WD_DEPENDENCY_CYCLE',
            severity: 'error',
            gate: 'Q02',
            message: `Cycle detected on acyclic relation "${relation}": ${cycle.join(' -> ')}`,
            file: edge.source.path,
            line: edge.source.line,
            column: edge.source.column,
          });
        }
      } else if (st === 0) {
        dfs(v, [...trail, v]);
      }
    }
    state.set(u, 2);
  }

  for (const node of [...nodes].sort()) {
    if ((state.get(node) ?? 0) === 0) {
      dfs(node, [node]);
    }
  }

  return diagnostics;
}

function getFileIdsFromDisk(absPath: string, cache: Map<string, Set<string>>): Set<string> {
  const cached = cache.get(absPath);
  if (cached) return cached;
  const ids = new Set<string>();
  try {
    const content = fs.readFileSync(absPath, 'utf8');
    for (const m of content.matchAll(/\bid\s*=\s*"([^"]+)"/g)) {
      ids.add(m[1]!);
    }
  } catch {
    // Unreadable file handled by caller
  }
  cache.set(absPath, ids);
  return ids;
}

export function validateProjectIntegrity(
  config: WindDocConfig,
  rootRealPath: string,
  parsedDocs: ParsedDocument[],
  resolved: ResolvedProject,
  priorDiagnostics: Diagnostic[],
): Diagnostic[] {
  const diagnostics: Diagnostic[] = [...priorDiagnostics, ...resolved.resolutionDiagnostics];
  const externalHtmlIdCache = new Map<string, Set<string>>();

  for (const parsed of parsedDocs) {
    diagnostics.push(...parsed.parseDiagnostics);
  }

  for (const doc of resolved.extractedByPath.values()) {
    diagnostics.push(...doc.metaDiagnostics, ...doc.securityDiagnostics);

    for (const link of doc.rawLinks) {
      const href = link.href.trim();
      if (!href || href.startsWith('http://') || href.startsWith('https://') || href.startsWith('mailto:') || href.startsWith('javascript:') || href.startsWith('vbscript:') || href.startsWith('data:')) {
        continue;
      }

      if (href.startsWith('#')) {
        const frag = href.slice(1);
        if (!doc.domIds.has(frag)) {
          diagnostics.push({
            code: 'WD_BROKEN_FRAGMENT',
            severity: 'error',
            gate: 'Q02',
            message: `Broken local fragment "#${frag}" in ${doc.relPath}`,
            file: doc.relPath,
            line: link.source.line,
            column: link.source.column,
          });
        }
        continue;
      }

      const [filePartRaw, frag] = href.split('#');
      const filePart = decodeURIComponent(filePartRaw ?? '');
      const candidateAbs = path.resolve(path.dirname(doc.absPath), filePart);

      if (!isPathWithinRoot(rootRealPath, candidateAbs)) {
        diagnostics.push({
          code: 'WD_LINK_PATH_TRAVERSAL',
          severity: 'error',
          gate: 'Q01',
          message: `Link target "${href}" escapes workspace root (${toPosixPath(candidateAbs)})`,
          file: doc.relPath,
          line: link.source.line,
          column: link.source.column,
        });
        continue;
      }

      if (!fs.existsSync(candidateAbs)) {
        diagnostics.push({
          code: 'WD_BROKEN_LINK_TARGET',
          severity: 'error',
          gate: 'Q02',
          message: `Broken local link target "${href}" from ${doc.relPath}`,
          file: doc.relPath,
          line: link.source.line,
          column: link.source.column,
        });
        continue;
      }

      let targetReal: string;
      try {
        targetReal = fs.realpathSync(candidateAbs);
      } catch {
        diagnostics.push({
          code: 'WD_BROKEN_LINK_TARGET',
          severity: 'error',
          gate: 'Q02',
          message: `Unresolvable link target "${href}"`,
          file: doc.relPath,
          line: link.source.line,
          column: link.source.column,
        });
        continue;
      }

      if (!isPathWithinRoot(rootRealPath, targetReal)) {
        diagnostics.push({
          code: 'WD_LINK_PATH_TRAVERSAL',
          severity: 'error',
          gate: 'Q01',
          message: `Link target "${href}" escapes workspace root (${toPosixPath(targetReal)})`,
          file: doc.relPath,
          line: link.source.line,
          column: link.source.column,
        });
        continue;
      }

      if (frag && targetReal.endsWith('.html')) {
        const targetRel = toPosixPath(path.relative(rootRealPath, targetReal));
        const targetDoc = resolved.extractedByPath.get(targetRel);
        const targetIds = targetDoc ? targetDoc.domIds : getFileIdsFromDisk(targetReal, externalHtmlIdCache);
        if (!targetIds.has(frag)) {
          diagnostics.push({
            code: 'WD_BROKEN_FRAGMENT',
            severity: 'error',
            gate: 'Q02',
            message: `Broken fragment "#${frag}" in link "${href}" from ${doc.relPath}`,
            file: doc.relPath,
            line: link.source.line,
            column: link.source.column,
          });
        }
      }
    }
  }

  // Acyclicity checks per relation rule
  for (const [relName, rule] of Object.entries(RELATION_RULES) as [RelationName, (typeof RELATION_RULES)[RelationName]][]) {
    if (rule.acyclic) {
      diagnostics.push(...detectCyclesForRelation(resolved.snapshot.edges, relName));
    }
  }

  // Q03 Lifecycle: approved REQ/NFR must not point via specified-by to draft DES/API/UI when strictLifecycle enabled
  const getStatus = (id: string): LifecycleStatus | null => {
    return resolved.entitiesById.get(id)?.status ?? resolved.documentsById.get(id)?.status ?? null;
  };

  for (const edge of resolved.snapshot.edges) {
    if (edge.relation === 'specified-by') {
      const fromStatus = getStatus(edge.from);
      const toStatus = getStatus(edge.to);
      if (fromStatus === 'approved' && toStatus === 'draft') {
        diagnostics.push({
          code: 'WD_APPROVED_DEPENDS_ON_DRAFT',
          severity: config.strictLifecycle ? 'error' : 'warning',
          gate: 'Q03',
          message: `Approved "${edge.from}" is specified-by draft "${edge.to}"`,
          file: edge.source.path,
          line: edge.source.line,
          column: edge.source.column,
        });
      }
    }
  }

  // Schema check on assembled IR snapshot
  diagnostics.push(...validateSnapshotSchema(resolved.snapshot));

  diagnostics.sort((a, b) => {
    const ka = `${a.severity}|${a.file}|${String(a.line ?? 0).padStart(6, '0')}|${a.code}|${a.message}`;
    const kb = `${b.severity}|${b.file}|${String(b.line ?? 0).padStart(6, '0')}|${b.code}|${b.message}`;
    return ka < kb ? -1 : ka > kb ? 1 : 0;
  });

  return diagnostics;
}
