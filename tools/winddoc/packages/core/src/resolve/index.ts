import path from 'node:path';
import { GENERATOR_VERSION, RELATION_RULES, SCHEMA_VERSION } from '../constants.js';
import type { RegistryBuild } from '../registry/index.js';
import type {
  BacklinkEntry,
  Diagnostic,
  EdgeRecord,
  ExtractedDocument,
  RedirectEntry,
  RelationName,
  ResolvedProject,
  WindDocConfig,
} from '../types.js';

export function refKey(filePath: string, line: number, column: number, targetRef: string): string {
  return `${filePath}:${line}:${column}:${targetRef}`;
}

function isKnownRelation(rel: string): rel is RelationName {
  return Object.prototype.hasOwnProperty.call(RELATION_RULES, rel);
}

export function resolveProject(
  config: WindDocConfig,
  extractedDocs: ExtractedDocument[],
  registry: RegistryBuild,
  sourceRevision = 'worktree',
): ResolvedProject {
  const diagnostics: Diagnostic[] = [];
  const edges: EdgeRecord[] = [];
  const backlinks: Record<string, BacklinkEntry[]> = {};
  const redirects: RedirectEntry[] = [];
  const resolvedHrefByKey = new Map<string, string>();
  const extractedByPath = new Map<string, ExtractedDocument>();

  for (const doc of extractedDocs) {
    extractedByPath.set(doc.relPath, doc);
  }

  const getTargetLocation = (
    id: string,
  ): { path: string; anchor: string; prefix: string; kind: string } | null => {
    const doc = registry.documentsById.get(id);
    if (doc) {
      const anchor = extractedByPath.get(doc.path)?.domIds.has(doc.id) ? doc.id : '';
      return { path: doc.path, anchor, prefix: 'DOC', kind: doc.type };
    }
    const ent = registry.entitiesById.get(id);
    if (ent) {
      return {
        path: ent.source.path,
        anchor: ent.anchor,
        prefix: ent.id.split('-')[0]!,
        kind: ent.kind,
      };
    }
    return null;
  };

  // Emit redirect entries for aliases
  for (const [alias, targetId] of [...registry.aliasToId.entries()].sort((a, b) =>
    a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0,
  )) {
    const loc = getTargetLocation(targetId);
    if (loc) {
      redirects.push({
        alias,
        targetId,
        targetPath: loc.path,
        targetAnchor: loc.anchor,
      });
    }
  }

  // Derived contains edges (DOC -> entity)
  for (const ent of registry.entities) {
    const doc = registry.documentsById.get(ent.documentId);
    if (doc) {
      edges.push({
        from: doc.id,
        to: ent.id,
        relation: 'contains',
        source: ent.source,
        assertion: 'derived',
      });
    }
  }

  // Resolve authored data-ref edges
  const seenEdges = new Set(edges.map((edge) => `${edge.from}|${edge.relation}|${edge.to}`));
  for (const doc of extractedDocs) {
    for (const ref of doc.authoredRefs) {
      let targetId = ref.targetRef;
      if (!registry.documentsById.has(targetId) && !registry.entitiesById.has(targetId)) {
        const aliased = registry.aliasToId.get(targetId);
        if (aliased) {
          targetId = aliased;
        } else {
          diagnostics.push({
            code: 'WD_UNRESOLVED_REF',
            severity: 'error',
            gate: 'Q02',
            message: `Unresolved data-ref="${ref.targetRef}" from "${ref.fromId}"`,
            file: ref.source.path,
            line: ref.source.line,
            column: ref.source.column,
          });
          continue;
        }
      }

      if (!isKnownRelation(ref.relation)) {
        diagnostics.push({
          code: 'WD_UNKNOWN_RELATION',
          severity: 'error',
          gate: 'Q02',
          message: `Unknown data-relation="${ref.relation}" targeting "${targetId}"`,
          file: ref.source.path,
          line: ref.source.line,
          column: ref.source.column,
        });
        continue;
      }

      const dedupeKey = `${ref.fromId}|${ref.relation}|${targetId}`;
      const duplicate = seenEdges.has(dedupeKey);
      if (duplicate) {
        diagnostics.push({
          code: 'WD_DUPLICATE_EDGE',
          severity: 'warning',
          gate: 'Q02',
          message: `Repeated reference shares one edge: ${ref.fromId} -[${ref.relation}]-> ${targetId}`,
          file: ref.source.path,
          line: ref.source.line,
          column: ref.source.column,
        });
      } else {
        seenEdges.add(dedupeKey);
      }

      const fromLoc = getTargetLocation(ref.fromId);
      const toLoc = getTargetLocation(targetId);
      if (fromLoc && toLoc) {
        const rule = RELATION_RULES[ref.relation];
        if (rule.allowedFrom && !rule.allowedFrom.includes(fromLoc.prefix)) {
          diagnostics.push({
            code: 'WD_INVALID_RELATION_SOURCE',
            severity: 'error',
            gate: 'Q02',
            message: `Relation "${ref.relation}" cannot originate from ${fromLoc.prefix} (${ref.fromId}); expected ${rule.allowedFrom.join('/')}`,
            file: ref.source.path,
            line: ref.source.line,
            column: ref.source.column,
          });
        }
        if (rule.allowedTo && !rule.allowedTo.includes(toLoc.prefix)) {
          diagnostics.push({
            code: 'WD_INVALID_RELATION_TARGET',
            severity: 'error',
            gate: 'Q02',
            message: `Relation "${ref.relation}" from "${ref.fromId}" cannot target ${toLoc.prefix} (${targetId}); expected ${rule.allowedTo.join('/')}`,
            file: ref.source.path,
            line: ref.source.line,
            column: ref.source.column,
          });
        }
        if (rule.sameKind && fromLoc.prefix !== toLoc.prefix) {
          diagnostics.push({
            code: 'WD_INVALID_SUPERSEDE_KIND',
            severity: 'error',
            gate: 'Q02',
            message: `Relation "superseded-by" requires matching kind (${fromLoc.prefix} vs ${toLoc.prefix})`,
            file: ref.source.path,
            line: ref.source.line,
            column: ref.source.column,
          });
        }

        const relFromDir = path.posix.dirname(doc.relPath);
        const relToFile = path.posix.relative(relFromDir, toLoc.path) || path.posix.basename(toLoc.path);
        const encodedPath = relToFile.split('/').map(encodeURIComponent).join('/');
        const computedHref = toLoc.anchor ? `${encodedPath}#${encodeURIComponent(toLoc.anchor)}` : encodedPath;
        resolvedHrefByKey.set(
          refKey(ref.source.path, ref.source.line, ref.source.column, ref.targetRef),
          computedHref,
        );

        if (!duplicate) {
          if (!backlinks[targetId]) backlinks[targetId] = [];
          backlinks[targetId]!.push({
            from: ref.fromId,
            relation: ref.relation,
            inverseRelation: rule.inverse,
            sourcePath: ref.source.path,
            sourceAnchor: fromLoc.anchor,
            line: ref.source.line,
          });
        }
      }

      if (duplicate) continue;
      edges.push({
        from: ref.fromId,
        to: targetId,
        relation: ref.relation,
        source: ref.source,
        assertion: 'authored',
      });
    }
  }

  edges.sort((a, b) => {
    const ka = `${a.from}|${a.relation}|${a.to}|${a.assertion}`;
    const kb = `${b.from}|${b.relation}|${b.to}|${b.assertion}`;
    return ka < kb ? -1 : ka > kb ? 1 : 0;
  });

  for (const list of Object.values(backlinks)) {
    list.sort((a, b) => {
      const ka = `${a.from}|${a.relation}|${a.sourcePath}:${a.line}`;
      const kb = `${b.from}|${b.relation}|${b.sourcePath}:${b.line}`;
      return ka < kb ? -1 : ka > kb ? 1 : 0;
    });
  }

  return {
    snapshot: {
      schemaVersion: config.schemaVersion || SCHEMA_VERSION,
      generatorVersion: GENERATOR_VERSION,
      sourceRevision,
      documents: registry.documents,
      entities: registry.entities,
      edges,
      evidence: registry.evidence,
    },
    backlinks,
    redirects,
    resolvedHrefByKey,
    resolutionDiagnostics: diagnostics,
    documentsById: registry.documentsById,
    entitiesById: registry.entitiesById,
    aliasToId: registry.aliasToId,
    extractedByPath,
  };
}
