import type {
  ContextResult,
  ContextSection,
  DocumentRecord,
  EntityRecord,
  ImpactNode,
  ImpactResult,
  RelationName,
  Snapshot,
} from '../types.js';

export type LookupResult =
  | { found: true; kind: 'document'; item: DocumentRecord }
  | { found: true; kind: 'entity'; item: EntityRecord }
  | { found: false; id: string };

export function getByUid(snapshot: Snapshot, id: string): LookupResult {
  const doc = snapshot.documents.find((d) => d.id === id);
  if (doc) return { found: true, kind: 'document', item: doc };
  const ent = snapshot.entities.find((e) => e.id === id);
  if (ent) return { found: true, kind: 'entity', item: ent };
  return { found: false, id };
}

export function analyzeImpact(
  snapshot: Snapshot,
  rootIds: string[],
  options: { depth?: number; limit?: number; relationTypes?: RelationName[] } = {},
): ImpactResult {
  const maxDepth = Math.max(1, Math.min(options.depth ?? 2, 10));
  const limit = Math.max(1, Math.min(options.limit ?? 100, 500));
  const allowedRelations = options.relationTypes ? new Set<string>(options.relationTypes) : null;

  const titleAndKind = new Map<string, { kind: string; title: string }>();
  for (const d of snapshot.documents) titleAndKind.set(d.id, { kind: d.type, title: d.title });
  for (const e of snapshot.entities) titleAndKind.set(e.id, { kind: e.kind, title: e.title });

  // Inbound adjacency: if X -[depends-on/specified-by/...]-> Y, changing Y impacts X
  const inbound = new Map<string, Array<{ from: string; relation: string }>>();
  for (const edge of snapshot.edges) {
    if (allowedRelations && !allowedRelations.has(edge.relation)) continue;
    const list = inbound.get(edge.to) ?? [];
    list.push({ from: edge.from, relation: edge.relation });
    inbound.set(edge.to, list);
  }
  for (const list of inbound.values()) {
    list.sort((a, b) => (a.from < b.from ? -1 : a.from > b.from ? 1 : 0));
  }

  const visited = new Set<string>(rootIds);
  const queue: Array<{ id: string; depth: number; path: string[]; relationPath: string[] }> = rootIds.map(
    (id) => ({ id, depth: 0, path: [id], relationPath: [] }),
  );
  const affected: ImpactNode[] = [];
  let truncated = false;

  while (queue.length > 0) {
    const cur = queue.shift()!;
    if (cur.depth >= maxDepth) continue;

    for (const next of inbound.get(cur.id) ?? []) {
      if (visited.has(next.from)) continue;
      if (affected.length >= limit) {
        truncated = true;
        break;
      }
      visited.add(next.from);
      const meta = titleAndKind.get(next.from) ?? { kind: 'unknown', title: next.from };
      const node: ImpactNode = {
        id: next.from,
        kind: meta.kind,
        title: meta.title,
        depth: cur.depth + 1,
        path: [...cur.path, next.from],
        relationPath: [...cur.relationPath, next.relation],
      };
      affected.push(node);
      queue.push({
        id: next.from,
        depth: cur.depth + 1,
        path: node.path,
        relationPath: node.relationPath,
      });
    }
    if (truncated) break;
  }

  return {
    rootIds,
    depth: maxDepth,
    limit,
    truncated,
    affected,
  };
}

function estimateTokens(text: string): number {
  return Math.max(1, Math.ceil(text.length / 4));
}

export function buildContext(
  snapshot: Snapshot,
  options: { ids: string[]; maxTokens?: number; approvedOnly?: boolean },
): ContextResult {
  const maxTokens = Math.max(50, Math.min(options.maxTokens ?? 4000, 32000));
  const approvedOnly = options.approvedOnly ?? false;
  const docMap = new Map(snapshot.documents.map((d) => [d.id, d]));
  const entMap = new Map(snapshot.entities.map((e) => [e.id, e]));

  const sections: ContextSection[] = [];
  const omittedIds: string[] = [];
  const unresolvedIds: string[] = [];
  let usedTokens = 0;
  let truncated = false;

  for (const id of options.ids) {
    const ent = entMap.get(id);
    if (ent) {
      if (approvedOnly && ent.status !== 'approved') {
        omittedIds.push(id);
        continue;
      }
      const parentDoc = docMap.get(ent.documentId);
      const bodyText = ent.text || ent.title;
      const tokens = estimateTokens(bodyText);
      if (usedTokens + tokens > maxTokens) {
        omittedIds.push(id);
        truncated = true;
        continue;
      }
      usedTokens += tokens;
      sections.push({
        id: ent.id,
        kind: ent.kind,
        docId: ent.documentId,
        title: ent.title,
        status: ent.status,
        revision: parentDoc?.revision ?? 1,
        hash: ent.hash,
        path: ent.source.path,
        anchor: ent.anchor,
        estimatedTokens: tokens,
        text: bodyText,
      });
      continue;
    }

    const doc = docMap.get(id);
    if (doc) {
      if (approvedOnly && doc.status !== 'approved') {
        omittedIds.push(id);
        continue;
      }
      const docEntities = snapshot.entities.filter(
        (e) => e.documentId === doc.id && (!approvedOnly || e.status === 'approved'),
      );
      const summaryText =
        docEntities.length > 0
          ? docEntities.map((e) => `${e.id}: ${e.title}`).join('\n')
          : doc.title;
      const tokens = estimateTokens(summaryText);
      if (usedTokens + tokens > maxTokens) {
        omittedIds.push(id);
        truncated = true;
        continue;
      }
      usedTokens += tokens;
      sections.push({
        id: doc.id,
        kind: doc.type,
        docId: doc.id,
        title: doc.title,
        status: doc.status,
        revision: doc.revision,
        hash: doc.hash,
        path: doc.path,
        anchor: doc.id,
        estimatedTokens: tokens,
        text: summaryText,
      });
      continue;
    }

    unresolvedIds.push(id);
  }

  return {
    requestedIds: options.ids,
    approvedOnly,
    maxTokens,
    usedTokens,
    truncated,
    sections,
    omittedIds,
    unresolvedIds,
  };
}
