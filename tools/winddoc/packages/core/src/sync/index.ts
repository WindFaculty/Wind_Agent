/**
 * winddoc sync — sinh lại các vùng khung trang (generated regions) trong HTML nguồn.
 *
 * Vùng sinh nằm giữa hai marker:
 *   <!-- winddoc:sync NAME -->
 *   … nội dung do công cụ ghi, không sửa tay …
 *   <!-- /winddoc:sync NAME -->
 *
 * NAME ∈ crumbs | nav | meta | toc | pager | diagram:VIEW. Nguồn dữ liệu: navFile (thứ tự, nhóm, tiêu đề ngắn),
 * metadata winddoc:* của trang, heading có id trong `.prose`, và với diagram:VIEW là mô hình kiến trúc
 * (modelFile) cộng đồ thị ID của tài liệu. Phần tác giả viết không bị đụng tới.
 * Kết quả tất định: cùng đầu vào → cùng byte đầu ra (LF).
 */
import fs from 'node:fs';
import path from 'node:path';
import type { Element, ElementContent, Root, RootContent } from 'hast';
import { normalizeLineEndings, parseHtmlFile } from '../parse/index.js';
import type { Diagnostic, WindDocConfig } from '../types.js';
import { discoverHtmlFiles } from '../discover/index.js';
import { loadProjectModel, RefIndex, renderView, type ArchitectureModel, type DiagramEnv } from '../model/index.js';
import { validateProject } from '../pipeline.js';
import type { TraceReport } from '../types.js';

export const SYNC_REGIONS = ['crumbs', 'nav', 'meta', 'toc', 'pager'] as const;
export type SyncRegion = (typeof SYNC_REGIONS)[number];
/** Vùng sơ đồ: `diagram:<khóa view trong modelFile>`. */
export const DIAGRAM_REGION_RE = /^diagram:[a-z0-9-]+$/;

function isKnownRegion(name: string): boolean {
  return (SYNC_REGIONS as readonly string[]).includes(name) || DIAGRAM_REGION_RE.test(name);
}

export interface NavPage {
  path: string;
  title: string;
}

export interface NavSection {
  title: string;
  pages: NavPage[];
}

export interface NavFile {
  schemaVersion: string;
  home: string;
  homeLabel?: string;
  sections: NavSection[];
}

export interface SyncFileResult {
  path: string;
  changed: boolean;
  regions: string[];
}

export interface SyncResult {
  ok: boolean;
  exitCode: number;
  check: boolean;
  files: SyncFileResult[];
  changedFiles: string[];
  diagnostics: Diagnostic[];
}

const STATUS_LABELS: Record<string, string> = {
  draft: 'Draft',
  'in-review': 'In review',
  approved: 'Approved',
  superseded: 'Superseded',
  deprecated: 'Deprecated',
};

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function relHref(fromPage: string, toPage: string): string {
  const rel = path.posix.relative(path.posix.dirname(fromPage), toPage);
  return rel === '' ? path.posix.basename(toPage) : rel;
}

function classList(node: Element): string[] {
  const cls: unknown = node.properties?.className;
  if (Array.isArray(cls)) return cls.map(String);
  if (typeof cls === 'string') return cls.split(/\s+/);
  return [];
}

function textOf(node: ElementContent | RootContent, skipAnchor = true): string {
  if (node.type === 'text') return node.value;
  if (node.type !== 'element') return '';
  if (skipAnchor && node.tagName === 'a' && classList(node).includes('anchor')) return '';
  return node.children.map((c) => textOf(c, skipAnchor)).join('');
}

function findFirst(node: Root | Element, pred: (el: Element) => boolean): Element | undefined {
  for (const child of node.children) {
    if (child.type !== 'element') continue;
    if (pred(child)) return child;
    const hit = findFirst(child, pred);
    if (hit) return hit;
  }
  return undefined;
}

interface TocItem {
  id: string;
  text: string;
  level: 2 | 3;
}

/** Heading h2/h3 trong `.prose`; id lấy từ heading hoặc từ section cha khi heading là heading đầu tiên của section. */
export function collectToc(tree: Root): TocItem[] {
  const prose = findFirst(tree, (el) => classList(el).includes('prose'));
  if (!prose) return [];
  const items: TocItem[] = [];

  function walk(node: Element, parentSectionId: string | null, parentHeadingClaimed: { v: boolean }): void {
    for (const child of node.children) {
      if (child.type !== 'element') continue;
      if (child.tagName === 'nav' || child.tagName === 'aside') continue;
      if (child.tagName === 'h2' || child.tagName === 'h3') {
        const ownId = typeof child.properties?.id === 'string' ? child.properties.id : null;
        let id = ownId;
        if (!id && parentSectionId && !parentHeadingClaimed.v) id = parentSectionId;
        if (parentSectionId && !parentHeadingClaimed.v) parentHeadingClaimed.v = true;
        const text = textOf(child).replace(/\s+/g, ' ').trim();
        if (id && text) items.push({ id, text, level: child.tagName === 'h2' ? 2 : 3 });
        continue;
      }
      if (child.tagName === 'section' || child.tagName === 'article') {
        const sid = typeof child.properties?.id === 'string' ? child.properties.id : null;
        walk(child, sid, { v: false });
        continue;
      }
      walk(child, parentSectionId, parentHeadingClaimed);
    }
  }

  walk(prose, null, { v: true });
  return items;
}

interface PageMeta {
  id?: string;
  type?: string;
  status?: string;
  owner?: string;
  revision?: string;
}

function collectMeta(tree: Root): PageMeta {
  const meta: PageMeta = {};
  function walk(node: Root | Element): void {
    for (const child of node.children) {
      if (child.type !== 'element') continue;
      if (child.tagName === 'meta') {
        const name = child.properties?.name;
        const content = child.properties?.content;
        if (typeof name === 'string' && typeof content === 'string' && name.startsWith('winddoc:')) {
          const key = name.slice('winddoc:'.length) as keyof PageMeta;
          if (key === 'id' || key === 'type' || key === 'status' || key === 'owner' || key === 'revision') {
            meta[key] = content.trim();
          }
        }
      }
      if (child.tagName !== 'body') walk(child);
    }
  }
  walk(tree);
  return meta;
}

interface PageContext {
  page: NavPage;
  sectionIndex: number;
  flatIndex: number;
}

function renderNav(nav: NavFile, current: string): string[] {
  const lines = ['<nav id="site-nav" class="site-nav" aria-label="Danh mục tài liệu">'];
  for (const section of nav.sections) {
    lines.push(`  <h2>${escapeHtml(section.title)}</h2>`, '  <ul>');
    for (const p of section.pages) {
      const cur = p.path === current ? ' aria-current="page"' : '';
      lines.push(`    <li><a href="${escapeHtml(relHref(current, p.path))}"${cur}>${escapeHtml(p.title)}</a></li>`);
    }
    lines.push('  </ul>');
  }
  lines.push('</nav>');
  return lines;
}

function renderCrumbs(nav: NavFile, ctx: PageContext): string[] {
  const current = ctx.page.path;
  const items: string[] = [];
  if (current !== nav.home) {
    items.push(`<li><a href="${escapeHtml(relHref(current, nav.home))}">${escapeHtml(nav.homeLabel ?? 'Tài liệu')}</a></li>`);
    const section = nav.sections[ctx.sectionIndex]!;
    const first = section.pages[0]!;
    items.push(
      first.path === current
        ? `<li>${escapeHtml(section.title)}</li>`
        : `<li><a href="${escapeHtml(relHref(current, first.path))}">${escapeHtml(section.title)}</a></li>`,
    );
  }
  items.push(`<li aria-current="page">${escapeHtml(ctx.page.title)}</li>`);
  return ['<nav class="crumbs" aria-label="Vị trí trang">', '  <ol>', ...items.map((i) => `    ${i}`), '  </ol>', '</nav>'];
}

function renderMeta(meta: PageMeta): string[] {
  if (!meta.id) return [];
  const status = meta.status ?? 'draft';
  const rows: [string, string][] = [
    ['Document ID', `<code>${escapeHtml(meta.id)}</code>`],
    ['Loại', escapeHtml(meta.type ?? '—')],
    ['Trạng thái', `<span class="chip" data-state="${escapeHtml(status)}">${escapeHtml(STATUS_LABELS[status] ?? status)}</span>`],
    ['Owner', escapeHtml(meta.owner ?? '—')],
    ['Revision', escapeHtml(meta.revision ?? '—')],
  ];
  return [
    '<dl class="page-meta">',
    ...rows.map(([k, v]) => `  <div><dt>${k}</dt><dd>${v}</dd></div>`),
    '</dl>',
  ];
}

function renderToc(items: TocItem[]): string[] {
  if (items.length === 0) return [];
  const lines = ['<aside class="toc" aria-labelledby="toc-title">', '  <h2 id="toc-title">Trên trang này</h2>', '  <ul>'];
  let i = 0;
  while (i < items.length) {
    const item = items[i]!;
    const children: TocItem[] = [];
    let j = i + 1;
    if (item.level === 2) {
      while (j < items.length && items[j]!.level === 3) children.push(items[j++]!);
    }
    const link = `<a href="#${escapeHtml(item.id)}">${escapeHtml(item.text)}</a>`;
    if (children.length === 0) {
      lines.push(`    <li>${link}</li>`);
    } else {
      lines.push(`    <li>${link}`, '      <ul>');
      for (const c of children) lines.push(`        <li><a href="#${escapeHtml(c.id)}">${escapeHtml(c.text)}</a></li>`);
      lines.push('      </ul>', '    </li>');
    }
    i = j;
  }
  lines.push('  </ul>', '</aside>');
  return lines;
}

function renderPager(flat: NavPage[], ctx: PageContext, meta: PageMeta): string[] {
  const current = ctx.page.path;
  const prev = flat[ctx.flatIndex - 1];
  const next = flat[ctx.flatIndex + 1];
  const lines: string[] = [];
  if (prev || next) {
    lines.push('<nav class="pager" aria-label="Trang trước và sau">');
    if (prev) lines.push(`  <a class="prev" href="${escapeHtml(relHref(current, prev.path))}"><span>← Trước</span>${escapeHtml(prev.title)}</a>`);
    if (next) lines.push(`  <a class="next" href="${escapeHtml(relHref(current, next.path))}"><span>Tiếp →</span>${escapeHtml(next.title)}</a>`);
    lines.push('</nav>');
  }
  const idPart = meta.id ? `<code>${escapeHtml(meta.id)}</code> · rev ${escapeHtml(meta.revision ?? '?')} · ` : '';
  lines.push(`<footer class="doc-foot">${idPart}Nguồn: <code>${escapeHtml(current)}</code> · Khung trang sinh bởi <code>winddoc sync</code></footer>`);
  return lines;
}

const MARKER_RE = /^([ \t]*)<!-- winddoc:sync ([a-z]+(?::[a-z0-9-]+)?) -->[ \t]*\n([\s\S]*?)^[ \t]*<!-- \/winddoc:sync \2 -->/gm;
const OPEN_RE = /<!-- winddoc:sync [a-z]+(?::[a-z0-9-]+)? -->/g;

/** Thay nội dung của mọi vùng sinh trong `text`. Trả về văn bản mới và danh sách vùng đã gặp. */
export function applyRegions(
  text: string,
  render: (region: string) => string[],
): { text: string; regions: string[]; unknown: string[] } {
  const regions: string[] = [];
  const unknown: string[] = [];
  const out = text.replace(MARKER_RE, (whole, indent: string, name: string) => {
    if (!isKnownRegion(name)) {
      unknown.push(name);
      return whole;
    }
    const region = name;
    regions.push(region);
    const body = render(region).map((l) => (l === '' ? '' : `${indent}${l}`));
    return [`${indent}<!-- winddoc:sync ${region} -->`, ...body, `${indent}<!-- /winddoc:sync ${region} -->`].join('\n');
  });
  return { text: out, regions, unknown };
}

export function loadNavFile(absPath: string): NavFile {
  const raw = JSON.parse(fs.readFileSync(absPath, 'utf8')) as NavFile;
  if (!raw || typeof raw !== 'object' || !Array.isArray(raw.sections) || typeof raw.home !== 'string') {
    throw new Error(`Invalid nav file: ${absPath}`);
  }
  return raw;
}

export function syncProject(
  config: WindDocConfig,
  configDir: string,
  options: { check?: boolean } = {},
): SyncResult {
  const check = options.check ?? false;
  const diagnostics: Diagnostic[] = [];
  const files: SyncFileResult[] = [];
  const rootAbs = path.resolve(configDir, config.rootDir);

  if (!config.navFile) {
    diagnostics.push({
      code: 'WD_SYNC_NO_NAV',
      severity: 'error',
      gate: 'Q02',
      message: 'winddoc.config.json không khai báo navFile',
      file: 'winddoc.config.json',
    });
    return { ok: false, exitCode: 1, check, files, changedFiles: [], diagnostics };
  }

  const navAbs = path.resolve(rootAbs, config.navFile);
  const nav = loadNavFile(navAbs);
  const flat: NavPage[] = [];
  const ctxByPath = new Map<string, PageContext>();

  nav.sections.forEach((section, sectionIndex) => {
    for (const page of section.pages) {
      if (ctxByPath.has(page.path)) {
        diagnostics.push({
          code: 'WD_SYNC_DUPLICATE_NAV_PAGE',
          severity: 'error',
          gate: 'Q02',
          message: `Trang xuất hiện hai lần trong nav: ${page.path}`,
          file: config.navFile!,
        });
        continue;
      }
      ctxByPath.set(page.path, { page, sectionIndex, flatIndex: flat.length });
      flat.push(page);
    }
  });

  if (!ctxByPath.has(nav.home)) {
    diagnostics.push({
      code: 'WD_SYNC_HOME_NOT_IN_NAV',
      severity: 'error',
      gate: 'Q02',
      message: `Trang home không có trong nav: ${nav.home}`,
      file: config.navFile,
    });
  }

  // Tài liệu chuẩn tắc phải có chỗ trong danh mục để người và agent tìm được.
  const discovered = discoverHtmlFiles(config, configDir);
  for (const f of discovered.files) {
    if (!ctxByPath.has(f.relPath)) {
      diagnostics.push({
        code: 'WD_SYNC_NOT_IN_NAV',
        severity: 'warning',
        gate: 'Q02',
        message: `Tài liệu không có trong ${config.navFile}`,
        file: f.relPath,
        hint: 'Thêm trang vào navFile hoặc loại khỏi include.',
      });
    }
  }

  // Sơ đồ cần đồ thị ID của toàn bộ tài liệu: chỉ dựng khi có trang dùng vùng diagram:*.
  let diagramState: { model: ArchitectureModel | null; refs: RefIndex; trace: TraceReport } | null = null;
  const diagramFor = (pagePath: string, region: string): string[] => {
    if (!diagramState) {
      const val = validateProject(config, configDir);
      const refs = new RefIndex(val.resolved.snapshot);
      const loaded = loadProjectModel(config, configDir, refs);
      diagnostics.push(...loaded.diagnostics);
      if (!config.modelFile) {
        diagnostics.push({
          code: 'WD_SYNC_NO_MODEL',
          severity: 'error',
          gate: 'Q02',
          message: 'Có vùng diagram:* nhưng winddoc.config.json không khai báo modelFile',
          file: 'winddoc.config.json',
        });
      }
      diagramState = { model: loaded.model, refs, trace: val.trace };
    }
    const key = region.slice('diagram:'.length);
    const state = diagramState;
    const view = state.model?.views.find((v) => v.key === key);
    if (!state.model || !view) {
      if (state.model) {
        diagnostics.push({
          code: 'WD_SYNC_UNKNOWN_VIEW',
          severity: 'error',
          gate: 'Q02',
          message: `Vùng ${region} không khớp view nào trong ${config.modelFile}`,
          file: pagePath,
        });
      }
      return [`<p class="callout" data-kind="warn">Sơ đồ <code>${key}</code> chưa dựng được từ mô hình.</p>`];
    }
    const env: DiagramEnv = { page: pagePath, refs: state.refs, trace: state.trace };
    return renderView(state.model, view, env);
  };

  for (const page of flat) {
    const abs = path.resolve(rootAbs, page.path);
    if (!fs.existsSync(abs)) {
      diagnostics.push({
        code: 'WD_SYNC_MISSING_FILE',
        severity: 'error',
        gate: 'Q02',
        message: `Trang trong nav không tồn tại: ${page.path}`,
        file: config.navFile,
      });
      continue;
    }
    const ctx = ctxByPath.get(page.path)!;
    const parsed = parseHtmlFile(page.path, abs, config.maxBytesPerDoc);
    const meta = collectMeta(parsed.tree);
    const toc = collectToc(parsed.tree);
    const original = normalizeLineEndings(parsed.rawText);

    const { text, regions, unknown } = applyRegions(original, (region) => {
      switch (region) {
        case 'nav':
          return renderNav(nav, page.path);
        case 'crumbs':
          return renderCrumbs(nav, ctx);
        case 'meta':
          return renderMeta(meta);
        case 'toc':
          return renderToc(toc);
        case 'pager':
          return renderPager(flat, ctx, meta);
        default:
          return diagramFor(page.path, region);
      }
    });

    for (const name of unknown) {
      diagnostics.push({
        code: 'WD_SYNC_UNKNOWN_REGION',
        severity: 'error',
        gate: 'Q02',
        message: `Vùng sinh không hợp lệ: ${name}`,
        file: page.path,
      });
    }
    const opens = (original.match(OPEN_RE) ?? []).length;
    if (opens !== regions.length + unknown.length) {
      diagnostics.push({
        code: 'WD_SYNC_UNBALANCED_MARKER',
        severity: 'error',
        gate: 'Q02',
        message: 'Marker winddoc:sync thiếu marker đóng tương ứng',
        file: page.path,
      });
    }
    if (regions.length === 0) {
      diagnostics.push({
        code: 'WD_SYNC_NO_REGIONS',
        severity: 'warning',
        gate: 'Q02',
        message: 'Trang có trong nav nhưng không có vùng winddoc:sync',
        file: page.path,
      });
    }

    const changed = text !== original || parsed.rawText !== original;
    files.push({ path: page.path, changed, regions });
    if (changed && check) {
      diagnostics.push({
        code: 'WD_SYNC_STALE',
        severity: 'error',
        gate: 'Q02',
        message: 'Khung trang lệch với nav/metadata/heading; chạy `winddoc sync`',
        file: page.path,
      });
    } else if (changed) {
      fs.writeFileSync(abs, text, 'utf8');
    }
  }

  const errorCount = diagnostics.filter((d) => d.severity === 'error').length;
  return {
    ok: errorCount === 0,
    exitCode: errorCount === 0 ? 0 : 1,
    check,
    files,
    changedFiles: files.filter((f) => f.changed).map((f) => f.path),
    diagnostics,
  };
}
