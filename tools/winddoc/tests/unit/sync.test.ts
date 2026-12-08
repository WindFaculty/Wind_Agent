import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { applyRegions, syncProject, type WindDocConfig } from '@winddoc/core';

const PAGE = (id: string, title: string, body: string) => `<!doctype html>
<html lang="vi">
<head>
  <meta charset="utf-8">
  <meta name="winddoc:id" content="${id}">
  <meta name="winddoc:type" content="guide">
  <meta name="winddoc:status" content="approved">
  <meta name="winddoc:owner" content="project-owner">
  <meta name="winddoc:revision" content="3">
  <title>${title}</title>
</head>
<body>
  <header class="topbar">
    <!-- winddoc:sync crumbs -->
    <!-- /winddoc:sync crumbs -->
  </header>
  <div class="shell">
    <!-- winddoc:sync nav -->
    <!-- /winddoc:sync nav -->
    <main id="content">
      <article id="${id}" data-type="document" data-status="approved">
        <header class="page-head">
          <h1>${title}</h1>
          <!-- winddoc:sync meta -->
          <!-- /winddoc:sync meta -->
        </header>
        <div class="prose">
${body}
        </div>
        <!-- winddoc:sync pager -->
        <!-- /winddoc:sync pager -->
      </article>
    </main>
    <!-- winddoc:sync toc -->
    <!-- /winddoc:sync toc -->
  </div>
</body>
</html>
`;

let root: string;
let config: WindDocConfig;

function write(rel: string, text: string): void {
  const abs = path.join(root, rel);
  fs.mkdirSync(path.dirname(abs), { recursive: true });
  fs.writeFileSync(abs, text, 'utf8');
}

function read(rel: string): string {
  return fs.readFileSync(path.join(root, rel), 'utf8');
}

beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-sync-'));
  write(
    'docs/nav.json',
    JSON.stringify({
      schemaVersion: '1.0.0',
      home: 'docs/index.html',
      sections: [
        { title: 'Bắt đầu', pages: [{ path: 'docs/index.html', title: 'Trang chủ' }] },
        {
          title: 'Gate G0',
          pages: [
            { path: 'docs/G0/plan.html', title: 'Kế hoạch' },
            { path: 'docs/G0/gate.html', title: 'Exit gate' },
          ],
        },
      ],
    }),
  );
  write('docs/index.html', PAGE('DOC-HUB-000', 'Trang chủ', '<section id="a"><h2>Mục A</h2></section>'));
  write(
    'docs/G0/plan.html',
    PAGE('DOC-G0-001', 'Kế hoạch', '<h2 id="muc-tieu">Mục tiêu <a class="anchor" href="#muc-tieu">#</a></h2><h3 id="pham-vi">Phạm vi</h3><h2>Không id</h2>'),
  );
  write('docs/G0/gate.html', PAGE('DOC-G0-006', 'Exit gate', '<p>Không có heading.</p>'));
  write('docs/orphan.html', PAGE('DOC-G0-099', 'Mồ côi', ''));
  config = {
    schemaVersion: '1.0.0',
    rootDir: '.',
    include: ['docs/**/*.html'],
    exclude: [],
    outDir: './out',
    navFile: 'docs/nav.json',
  };
});

afterEach(() => {
  fs.rmSync(root, { recursive: true, force: true });
});

describe('winddoc sync · vùng sinh khung trang', () => {
  it('sinh nav, crumbs, meta, toc, pager với đường dẫn tương đối và aria-current', () => {
    const res = syncProject(config, root);
    expect(res.ok).toBe(true);
    expect(res.changedFiles).toHaveLength(3);

    const plan = read('docs/G0/plan.html');
    expect(plan).toContain('<li><a href="plan.html" aria-current="page">Kế hoạch</a></li>');
    expect(plan).toContain('<li><a href="../index.html">Trang chủ</a></li>');
    expect(plan).toContain('<li aria-current="page">Kế hoạch</li>');
    expect(plan).toContain('<li>Gate G0</li>');
    expect(plan).toContain('<span class="chip" data-state="approved">Approved</span>');
    expect(plan).toContain('<a href="#muc-tieu">Mục tiêu</a>');
    expect(plan).toContain('<li><a href="#pham-vi">Phạm vi</a></li>');
    expect(plan).not.toContain('Không id</a>');
    expect(plan).toContain('<a class="prev" href="../index.html"><span>← Trước</span>Trang chủ</a>');
    expect(plan).toContain('<a class="next" href="gate.html"><span>Tiếp →</span>Exit gate</a>');

    const gate = read('docs/G0/gate.html');
    expect(gate).toContain('<li><a href="plan.html">Gate G0</a></li>');
    expect(gate).not.toContain('class="toc"');
    expect(gate).not.toContain('class="next"');

    const home = read('docs/index.html');
    expect(home).toContain('<a href="#a">Mục A</a>');
    expect(home).not.toContain('Tài liệu</a>');
  });

  it('cảnh báo tài liệu được include nhưng không có trong nav', () => {
    const res = syncProject(config, root);
    const warn = res.diagnostics.find((d) => d.code === 'WD_SYNC_NOT_IN_NAV');
    expect(warn?.file).toBe('docs/orphan.html');
    expect(warn?.severity).toBe('warning');
  });

  it('tất định: chạy lần hai không đổi byte nào và --check đạt', () => {
    syncProject(config, root);
    const snapshot = read('docs/G0/plan.html');
    const second = syncProject(config, root);
    expect(second.changedFiles).toHaveLength(0);
    expect(read('docs/G0/plan.html')).toBe(snapshot);
    expect(syncProject(config, root, { check: true }).ok).toBe(true);
  });

  it('--check báo WD_SYNC_STALE khi heading hoặc nav đổi mà không ghi tệp', () => {
    syncProject(config, root);
    const before = read('docs/G0/plan.html').replace('Mục tiêu <a', 'Mục tiêu mới <a');
    write('docs/G0/plan.html', before);
    const res = syncProject(config, root, { check: true });
    expect(res.ok).toBe(false);
    expect(res.diagnostics.some((d) => d.code === 'WD_SYNC_STALE' && d.file === 'docs/G0/plan.html')).toBe(true);
    expect(read('docs/G0/plan.html')).toBe(before);
  });

  it('báo lỗi khi trang trong nav không tồn tại', () => {
    fs.rmSync(path.join(root, 'docs/G0/gate.html'));
    const res = syncProject(config, root);
    expect(res.diagnostics.some((d) => d.code === 'WD_SYNC_MISSING_FILE')).toBe(true);
    expect(res.exitCode).toBe(1);
  });

  it('applyRegions giữ thụt lề của marker và bỏ qua vùng lạ', () => {
    const src = '  <!-- winddoc:sync nav -->\n  old\n  <!-- /winddoc:sync nav -->\n<!-- winddoc:sync bogus -->\nx\n<!-- /winddoc:sync bogus -->';
    const out = applyRegions(src, () => ['<p>a</p>', '  <p>b</p>']);
    expect(out.text).toContain('  <!-- winddoc:sync nav -->\n  <p>a</p>\n    <p>b</p>\n  <!-- /winddoc:sync nav -->');
    expect(out.unknown).toEqual(['bogus']);
  });
});
