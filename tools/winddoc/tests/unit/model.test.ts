import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  checkModel,
  exportLikeC4,
  layoutLayered,
  loadConfig,
  RefIndex,
  renderView,
  syncProject,
  validateProject,
  type ArchitectureModel,
  type WindDocConfig,
} from '@winddoc/core';

const PAGE = (id: string, body: string) => `<!doctype html>
<html lang="vi">
<head>
  <meta charset="utf-8">
  <meta name="winddoc:id" content="${id}">
  <meta name="winddoc:type" content="architecture">
  <meta name="winddoc:status" content="draft">
  <meta name="winddoc:owner" content="project-owner">
  <meta name="winddoc:revision" content="1">
  <title>${id}</title>
</head>
<body>
  <main id="content">
    <article id="${id}" data-type="document" data-status="draft">
      <div class="prose">
${body}
      </div>
    </article>
  </main>
</body>
</html>
`;

const MODULES = `
<section id="MOD-A-001" data-type="module" data-status="draft"><h2>MOD-A-001 · Shell</h2>
  <a data-ref="MOD-B-001" data-relation="depends-on" href="#MOD-B-001">B</a>
  <a data-ref="MOD-C-001" data-relation="depends-on" href="#MOD-C-001">C</a>
  <a data-ref="EVT-A-001" data-relation="consumes" href="#EVT-A-001">E</a>
</section>
<section id="MOD-B-001" data-type="module" data-status="draft"><h2>MOD-B-001 · Host</h2>
  <a data-ref="MOD-C-001" data-relation="depends-on" href="#MOD-C-001">C</a>
  <a data-ref="EVT-A-001" data-relation="emits" href="#EVT-A-001">E</a>
</section>
<section id="MOD-C-001" data-type="module" data-status="approved"><h2>MOD-C-001 · Store</h2></section>
<section id="EVT-A-001" data-type="event" data-status="draft"><h2>EVT-A-001 · Changed</h2></section>
<section id="REQ-A-001" data-type="requirement" data-status="draft"><h2>REQ-A-001 · Phải lưu</h2>
  <a data-ref="MOD-C-001" data-relation="allocated-to" href="#MOD-C-001">C</a>
  <a data-ref="TC-A-001" data-relation="verified-by" href="#TC-A-001">T</a>
</section>
<section id="TC-A-001" data-type="test-case" data-status="draft"><h2>TC-A-001 · Lưu được</h2></section>
<!-- winddoc:sync diagram:mods -->
<!-- /winddoc:sync diagram:mods -->
`;

const MODEL: ArchitectureModel = {
  schemaVersion: '1.0.0',
  elements: [
    { key: 'user', kind: 'person', title: 'Người dùng' },
    { key: 'app', kind: 'system', title: 'Ứng dụng', ref: 'MOD-A-001' },
    { key: 'db', kind: 'store', title: 'Kho', ref: 'MOD-C-001' },
  ],
  relations: [
    { from: 'user', to: 'app', label: 'Dùng' },
    { from: 'app', to: 'db', label: 'Ghi', kind: 'data' },
    { from: 'user', to: 'db', label: 'Đọc trực tiếp' },
  ],
  views: [
    { key: 'ctx', type: 'layered', title: 'Bối cảnh', rows: [['user'], ['app'], ['db']], zones: [{ title: 'Trong', tone: 'trusted', from: 1, to: 2 }] },
    { key: 'mods', type: 'modules', title: 'Module' },
    { key: 'evts', type: 'events', title: 'Sự kiện' },
    { key: 'trace', type: 'trace', title: 'Truy vết' },
    {
      key: 'seq',
      type: 'sequence',
      title: 'Luồng',
      participants: ['user', 'app', 'db'],
      steps: [
        { from: 'user', to: 'app', label: 'Bấm', ref: 'MOD-A-001' },
        { from: 'app', to: 'app', label: 'Tự xử lý' },
        { section: 'Nếu lỗi' },
        { note: 'Ghi chú', over: ['app', 'db'] },
        { from: 'db', to: 'user', label: 'Kết quả', kind: 'return' },
      ],
    },
    {
      key: 'st',
      type: 'state',
      title: 'Trạng thái',
      states: [
        { key: 'a', title: 'Queued', col: 0, row: 0, initial: true },
        { key: 'b', title: 'Done', col: 1, row: 0, final: true, tone: 'ok' },
        { key: 'c', title: 'Lost', col: 0, row: 1, final: true },
      ],
      groups: [{ key: 'live', title: 'Đang sống', states: ['a'] }],
      transitions: [
        { from: 'a', to: 'b', label: 'xong', bend: 20 },
        { from: 'live', to: 'c', label: 'sập' },
      ],
    },
    {
      key: 'tl',
      type: 'timeline',
      title: 'Mốc',
      tracks: [{ title: 'Sản phẩm', items: [{ title: 'M1', ref: 'MOD-C-001' }, { title: 'M2', ref: 'MOD-A-001' }, { title: 'M3' }] }],
    },
  ],
};

let root: string;
let config: WindDocConfig;

function write(rel: string, text: string): void {
  const abs = path.join(root, rel);
  fs.mkdirSync(path.dirname(abs), { recursive: true });
  fs.writeFileSync(abs, text, 'utf8');
}

beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-model-'));
  write('docs/arch.html', PAGE('DOC-ARCH-001', MODULES));
  write('docs/model.json', JSON.stringify(MODEL));
  write(
    'docs/nav.json',
    JSON.stringify({ schemaVersion: '1.0.0', home: 'docs/arch.html', sections: [{ title: 'A', pages: [{ path: 'docs/arch.html', title: 'Kiến trúc' }] }] }),
  );
  config = {
    schemaVersion: '1.0.0',
    rootDir: '.',
    include: ['docs/**/*.html'],
    exclude: [],
    outDir: 'dist',
    navFile: 'docs/nav.json',
    modelFile: 'docs/model.json',
  };
});

afterEach(() => {
  fs.rmSync(root, { recursive: true, force: true });
});

function env() {
  const val = validateProject(config, root);
  expect(val.errorCount, JSON.stringify(val.diagnostics, null, 2)).toBe(0);
  return { page: 'docs/arch.html', refs: new RefIndex(val.resolved.snapshot), trace: val.trace };
}

describe('model views', () => {
  it('mọi loại view sinh SVG an toàn, có bản chữ và liên kết tới anchor entity', () => {
    const e = env();
    for (const view of MODEL.views) {
      const html = renderView(MODEL, view, e).join('\n');
      expect(html, view.key).toContain('<svg class="dg"');
      expect(html, view.key).toContain('<details class="dg-text">');
      expect(html, view.key).not.toMatch(/<script|<foreignObject|\son[a-z]+="/i);
      expect(html, view.key).not.toMatch(/NaN|Infinity|undefined/);
    }
    const mods = renderView(MODEL, MODEL.views[1]!, e).join('\n');
    expect(mods).toContain('href="#MOD-B-001"');
    expect(mods).toContain('phụ thuộc');
    const trace = renderView(MODEL, MODEL.views[3]!, e).join('\n');
    expect(trace).toContain('TC-A-001');
    expect(trace).toContain('data-tone="none"');
    const tl = renderView(MODEL, MODEL.views[6]!, e).join('\n');
    expect(tl).toContain('data-state="done"');
    expect(tl).toContain('data-state="active"');
    expect(tl).toContain('data-state="planned"');
  });

  it('sinh tất định: hai lần render cho cùng byte', () => {
    const e = env();
    for (const view of MODEL.views) {
      expect(renderView(MODEL, view, e).join('\n')).toBe(renderView(MODEL, view, env()).join('\n'));
    }
  });

  it('layoutLayered không chồng nút trong cùng hàng và đi vòng qua nút giả', () => {
    const sizes = new Map(['a', 'b', 'c', 'd'].map((k) => [k, { w: 100, h: 40 }]));
    const lay = layoutLayered([['a'], ['b', 'c'], ['d']], sizes, [
      { id: 0, from: 'a', to: 'd' },
      { id: 1, from: 'a', to: 'b' },
    ], { keepOrder: true });
    const b = lay.nodes.get('b')!;
    const c = lay.nodes.get('c')!;
    expect(b.x + b.w).toBeLessThanOrEqual(c.x);
    expect(lay.edges.get(0)!.points.length).toBe(4);
    expect([...lay.nodes.keys()].some((k) => k.startsWith('~'))).toBe(false);
  });

  it('checkModel báo ID không tồn tại và khóa lạ', () => {
    const e = env();
    const bad: ArchitectureModel = {
      ...MODEL,
      elements: [...MODEL.elements, { key: 'x', kind: 'external', title: 'X', ref: 'MOD-Z-999' }],
      relations: [...MODEL.relations, { from: 'x', to: 'ghost', label: '?' }],
    };
    const codes = checkModel(bad, 'docs/model.json', e.refs).map((d) => d.code);
    expect(codes).toContain('WD_MODEL_UNRESOLVED_REF');
    expect(codes).toContain('WD_MODEL_UNKNOWN_KEY');
  });

  it('validate đưa lỗi mô hình vào kết quả', () => {
    write('docs/model.json', JSON.stringify({ ...MODEL, elements: [{ key: 'user', kind: 'person', title: 'U', ref: 'REQ-NONE-001' }] }));
    const val = validateProject(config, root);
    expect(val.diagnostics.map((d) => d.code)).toContain('WD_MODEL_UNRESOLVED_REF');
    write('docs/model.json', '{"schemaVersion":"1.0.0","elements":[{"key":"Bad Key"}],"relations":[],"views":[]}');
    expect(validateProject(config, root).diagnostics.map((d) => d.code)).toContain('WD_MODEL_SCHEMA');
  });

  it('sync điền vùng diagram:*, idempotent, và báo view không có', () => {
    const first = syncProject(config, root);
    expect(first.ok, JSON.stringify(first.diagnostics)).toBe(true);
    const text = fs.readFileSync(path.join(root, 'docs/arch.html'), 'utf8');
    expect(text).toContain('<figure class="diagram" data-view="mods">');
    expect(syncProject(config, root, { check: true }).ok).toBe(true);
    expect(validateProject(config, root).errorCount).toBe(0);

    write('docs/arch.html', PAGE('DOC-ARCH-001', `${MODULES}\n<!-- winddoc:sync diagram:nope -->\n<!-- /winddoc:sync diagram:nope -->`));
    const res = syncProject(config, root);
    expect(res.diagnostics.map((d) => d.code)).toContain('WD_SYNC_UNKNOWN_VIEW');
  });

  it('xuất LikeC4 có phần tử, quan hệ, module suy ra và liên kết tương đối', () => {
    const e = env();
    const c4 = exportLikeC4(MODEL, e.refs, '.winddoc/likec4');
    expect(c4).toContain("user = person 'Người dùng'");
    expect(c4).toContain("app -> db 'Ghi'");
    expect(c4).toContain("mod_a_001 -> mod_b_001 'phụ thuộc'");
    expect(c4).toContain('link ../../docs/arch.html#MOD-A-001');
    expect(c4).toMatch(/views \{\n {2}view index \{/);
  });
});

describe('mô hình thật của repo', () => {
  it('mọi view trong docs/model/windagent.model.json dựng được, không lỗi tham chiếu', () => {
    const loaded = loadConfig(path.resolve(import.meta.dirname, '../../winddoc.config.json'));
    const val = validateProject(loaded.config, loaded.configDir);
    expect(val.diagnostics.filter((d) => d.code.startsWith('WD_MODEL_'))).toEqual([]);
  });
});
