import path from 'node:path';
import type { LifecycleStatus, Snapshot } from '../types.js';

export interface RefInfo {
  id: string;
  path: string;
  anchor?: string;
  title: string;
  status: LifecycleStatus;
  kind: string;
}

/** Tra ID entity hoặc Document ID → vị trí và metadata, từ snapshot đã resolve. */
export class RefIndex {
  private readonly byId = new Map<string, RefInfo>();

  constructor(readonly snapshot: Snapshot) {
    const docPath = new Map(snapshot.documents.map((d) => [d.id, d.path]));
    for (const d of snapshot.documents) {
      this.byId.set(d.id, { id: d.id, path: d.path, title: d.title, status: d.status, kind: 'document' });
      for (const a of d.aliases ?? []) if (!this.byId.has(a)) this.byId.set(a, { id: d.id, path: d.path, title: d.title, status: d.status, kind: 'document' });
    }
    for (const e of snapshot.entities) {
      const p = docPath.get(e.documentId);
      if (!p) continue;
      const info: RefInfo = { id: e.id, path: p, anchor: e.anchor, title: e.title, status: e.status, kind: e.kind };
      this.byId.set(e.id, info);
      for (const a of e.aliases ?? []) if (!this.byId.has(a)) this.byId.set(a, info);
    }
  }

  get(id: string): RefInfo | undefined {
    return this.byId.get(id);
  }

  /** Đường dẫn tương đối từ trang `fromPage` (hoặc thư mục `fromDir` khi `isDir`) tới ID. */
  href(id: string, fromPage: string, isDir = false): string | undefined {
    const info = this.byId.get(id);
    if (!info) return undefined;
    const dir = isDir ? fromPage : path.posix.dirname(fromPage);
    let rel = path.posix.relative(dir, info.path);
    if (!isDir && info.path === fromPage) rel = '';
    if (rel === '' && !info.anchor) rel = path.posix.basename(info.path);
    return info.anchor ? `${rel}#${info.anchor}` : rel;
  }
}
