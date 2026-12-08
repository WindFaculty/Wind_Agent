import fs from 'node:fs';
import path from 'node:path';
import type { Element, Root } from 'hast';
import { visit } from 'unist-util-visit';
import { GENERATOR_VERSION, SCHEMA_VERSION } from '../constants.js';
import { sha256Hex } from '../parse/index.js';
import { refKey } from '../resolve/index.js';
import { checkOfflineOutput, loadPreviewFile, renderOfflinePage } from './offline.js';
import type {
  BuildManifest,
  BuildManifestFile,
  Diagnostic,
  ResolvedProject,
  TraceReport,
  WindDocConfig,
} from '../types.js';

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function stableJson(data: unknown): string {
  return JSON.stringify(data, null, 2) + '\n';
}

function encodePath(file: string): string {
  return file.split('/').map(encodeURIComponent).join('/');
}

function cloneTreeWithResolvedHrefs(tree: Root, relPath: string, resolved: ResolvedProject): Root {
  const cloned = structuredClone(tree);
  visit(cloned, 'element', (node: Element) => {
    if (node.tagName === 'a' && node.properties) {
      const dataRef = node.properties['dataRef'] ?? node.properties['data-ref'];
      if (typeof dataRef === 'string' && dataRef.trim()) {
        const line = node.position?.start?.line ?? 1;
        const col = node.position?.start?.column ?? 1;
        const resolvedHref = resolved.resolvedHrefByKey.get(refKey(relPath, line, col, dataRef.trim()));
        if (resolvedHref) {
          node.properties.href = resolvedHref;
        }
      }
    }
  });
  return cloned;
}

function portalShell(options: {
  title: string;
  activeNav: 'overview' | 'registry' | 'trace' | 'quality';
  bodyHtml: string;
  hasSearchScript?: boolean;
}): string {
  const navItem = (href: string, label: string, key: string) =>
    `<a href="${href}"${options.activeNav === key ? ' aria-current="page"' : ''}>${escapeHtml(label)}</a>`;

  return `<!DOCTYPE html>
<html lang="vi">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escapeHtml(options.title)} · WindDoc Portal</title>
  <link rel="stylesheet" href="assets/portal.css">
</head>
<body>
  <a class="skip" href="#noi-dung">Chuyển đến nội dung chính</a>
  <header class="topbar">
    <div class="topbar-inner">
      <div class="brand"><span class="brand-mark" aria-hidden="true">W</span><a href="index.html">WindDoc Portal</a></div>
      <nav class="top-nav" aria-label="Điều hướng chính">
        ${navItem('index.html', 'Overview', 'overview')}
        ${navItem('registry.html', 'Registry', 'registry')}
        ${navItem('trace.html', 'Traceability', 'trace')}
        ${navItem('quality.html', 'Quality', 'quality')}
      </nav>
    </div>
  </header>
  <main id="noi-dung" class="container" tabindex="-1">
    ${options.bodyHtml}
  </main>
  <footer class="footer">WindDoc Engine ${escapeHtml(GENERATOR_VERSION)} · Offline static portal (JS-off readable)</footer>
  ${options.hasSearchScript ? '<script src="assets/portal.js" defer></script>' : ''}
</body>
</html>
`;
}

function renderOverviewPage(resolved: ResolvedProject, trace: TraceReport): string {
  const { documents, entities, edges } = resolved.snapshot;
  const approvedDocs = documents.filter((d) => d.status === 'approved').length;
  const draftDocs = documents.filter((d) => d.status === 'draft').length;

  const docRows = documents
    .map(
      (d) =>
        `<tr><th scope="row"><code>${escapeHtml(d.id)}</code></th><td><a href="${escapeHtml(encodePath(d.path))}">${escapeHtml(d.title)}</a></td><td>${escapeHtml(d.type)}</td><td><span class="pill pill-${escapeHtml(d.status)}">${escapeHtml(d.status)}</span></td><td>v${d.revision}</td></tr>`,
    )
    .join('\n');

  const body = `
    <section class="hero">
      <p class="eyebrow">WindDoc Compiled Documentation Kernel</p>
      <h1>Tổng quan tài liệu &amp; trạng thái</h1>
      <p>Cổng tài liệu tĩnh sinh tự động từ HTML chuẩn tắc. Hoạt động offline và đọc đầy đủ khi tắt JavaScript.</p>
    </section>
    <section class="stats-grid" aria-label="Chỉ số tổng hợp">
      <div class="stat-card"><span>Tài liệu</span><strong>${documents.length}</strong><small>${approvedDocs} approved · ${draftDocs} draft</small></div>
      <div class="stat-card"><span>Thực thể</span><strong>${entities.length}</strong><small>Global UIDs</small></div>
      <div class="stat-card"><span>Quan hệ</span><strong>${edges.length}</strong><small>Authored + derived</small></div>
      <div class="stat-card"><span>Requirements</span><strong>${trace.summary.totalRequirements}</strong><small>${trace.summary.executedPassed} pass · ${trace.summary.plannedVerified} planned</small></div>
    </section>
    <section class="card">
      <h2>Danh mục tài liệu</h2>
      <section class="table-frame" tabindex="0" aria-label="Bảng tài liệu">
        <table>
          <thead><tr><th scope="col">ID</th><th scope="col">Tiêu đề</th><th scope="col">Loại</th><th scope="col">Trạng thái</th><th scope="col">Owner</th><th scope="col">Rev</th></tr></thead>
          <tbody>${docRows || '<tr><td colspan="6">Không có tài liệu</td></tr>'}</tbody>
        </table>
      </section>
    </section>
  `;

  return portalShell({ title: 'Tổng quan', activeNav: 'overview', bodyHtml: body });
}

function renderRegistryPage(resolved: ResolvedProject): string {
  const rows = resolved.snapshot.entities
    .map((e) => {
      const targetHref = `${escapeHtml(encodePath(e.source.path))}#${encodeURIComponent(e.anchor)}`;
      const backlinkCount = resolved.backlinks[e.id]?.length ?? 0;
      return `<tr data-filter-row="${escapeHtml((e.id + ' ' + e.kind + ' ' + e.status + ' ' + e.title).toLowerCase())}">
        <th scope="row"><a href="${targetHref}"><code>${escapeHtml(e.id)}</code></a></th>
        <td>${escapeHtml(e.kind)}</td>
        <td><span class="pill pill-${escapeHtml(e.status)}">${escapeHtml(e.status)}</span></td>
        <td>${escapeHtml(e.title)}</td>
        <td><code>${escapeHtml(e.source.path)}:${e.source.line}</code></td>
        <td>${backlinkCount}</td>
      </tr>`;
    })
    .join('\n');

  const body = `
    <section class="hero">
      <p class="eyebrow">Global Identity Registry</p>
      <h1>Từ điển &amp; Registry thực thể</h1>
      <p>Tra cứu toàn bộ ID chuẩn tắc, vị trí nguồn và số liên kết ngược (backlinks).</p>
    </section>
    <section class="card">
      <div class="filter-bar">
        <label for="registry-filter">Lọc nhanh theo UID, loại hoặc tiêu đề</label>
        <input id="registry-filter" type="search" placeholder="Ví dụ: ADR-DOC, REQ-AGT, approved...">
      </div>
      <section class="table-frame" tabindex="0" aria-label="Bảng thực thể">
        <table>
          <thead><tr><th scope="col">UID</th><th scope="col">Loại</th><th scope="col">Trạng thái</th><th scope="col">Tiêu đề</th><th scope="col">Nguồn</th><th scope="col">Backlinks</th></tr></thead>
          <tbody>${rows || '<tr><td colspan="6">Chưa có thực thể</td></tr>'}</tbody>
        </table>
      </section>
    </section>
  `;

  return portalShell({ title: 'Registry', activeNav: 'registry', bodyHtml: body, hasSearchScript: true });
}

function renderTracePage(trace: TraceReport): string {
  const rows = trace.rows
    .map(
      (r) => `<tr>
        <th scope="row"><code>${escapeHtml(r.requirementId)}</code></th>
        <td>${escapeHtml(r.title)}</td>
        <td><span class="pill pill-${escapeHtml(r.status)}">${escapeHtml(r.status)}</span></td>
        <td>${r.modules.map((m) => `<code>${escapeHtml(m)}</code>`).join(' ') || '—'}</td>
        <td>${r.designs.map((d) => `<code>${escapeHtml(d)}</code>`).join(' ') || '—'}</td>
        <td>${r.testCases.map((t) => `<code>${escapeHtml(t)}</code>`).join(' ') || '—'}</td>
        <td>${r.evidenceIds.map((e) => `<code>${escapeHtml(e)}</code>`).join(' ') || '—'}</td>
        <td><span class="pill pill-${escapeHtml(r.verificationStatus)}">${escapeHtml(r.verificationStatus)}</span></td>
      </tr>`,
    )
    .join('\n');

  const body = `
    <section class="hero">
      <p class="eyebrow">Traceability Matrix</p>
      <h1>Ma trận truy vết Yêu cầu → Thiết kế → Kiểm thử</h1>
      <p>Phân tách trạng thái <code>planned</code> (chưa chạy) với <code>pass</code> (có bằng chứng khớp commit/hash) và <code>stale</code>.</p>
    </section>
    <section class="card">
      <section class="table-frame" tabindex="0" aria-label="Bảng truy vết">
        <table>
          <thead><tr><th scope="col">Requirement</th><th scope="col">Tên</th><th scope="col">Status</th><th scope="col">Module</th><th scope="col">Design</th><th scope="col">Test Case</th><th scope="col">Evidence</th><th scope="col">Verify</th></tr></thead>
          <tbody>${rows || '<tr><td colspan="8">Không có yêu cầu (REQ/NFR) trong phạm vi</td></tr>'}</tbody>
        </table>
      </section>
    </section>
  `;

  return portalShell({ title: 'Traceability', activeNav: 'trace', bodyHtml: body });
}

function renderQualityPage(diagnostics: Diagnostic[], manifestFiles: BuildManifestFile[]): string {
  const errCount = diagnostics.filter((d) => d.severity === 'error').length;
  const warnCount = diagnostics.filter((d) => d.severity === 'warning').length;

  const diagRows = diagnostics
    .map(
      (d) => `<tr>
        <th scope="row"><code>${escapeHtml(d.code)}</code></th>
        <td>${escapeHtml(d.gate)}</td>
        <td><span class="pill pill-${escapeHtml(d.severity)}">${escapeHtml(d.severity)}</span></td>
        <td><code>${escapeHtml(d.file)}${d.line ? `:${d.line}` : ''}</code></td>
        <td>${escapeHtml(d.message)}</td>
      </tr>`,
    )
    .join('\n');

  const body = `
    <section class="hero">
      <p class="eyebrow">Quality Center</p>
      <h1>Kiểm định chất lượng &amp; Manifest</h1>
      <p>${errCount} error · ${warnCount} warning · ${manifestFiles.length + 2} artifact đã đóng gói.</p>
    </section>
    <section class="card">
      <h2>Diagnostics</h2>
      <section class="table-frame" tabindex="0" aria-label="Bảng diagnostics">
        <table>
          <thead><tr><th scope="col">Code</th><th scope="col">Gate</th><th scope="col">Mức</th><th scope="col">Vị trí</th><th scope="col">Thông điệp</th></tr></thead>
          <tbody>${diagRows || '<tr><td colspan="5">0 diagnostics — sạch lỗi</td></tr>'}</tbody>
        </table>
      </section>
    </section>
  `;

  return portalShell({ title: 'Quality', activeNav: 'quality', bodyHtml: body });
}

function ensurePortalAssets(stagingAssetsDir: string, rootRealPath: string): void {
  fs.mkdirSync(stagingAssetsDir, { recursive: true });
  const portalCssPkg = new URL('../../../portal/styles/portal.css', import.meta.url);
  const portalJsBundle = new URL('../../../portal/dist/bundle/portal.js', import.meta.url);

  if (fs.existsSync(portalCssPkg)) {
    fs.writeFileSync(path.join(stagingAssetsDir, 'portal.css'), fs.readFileSync(portalCssPkg, 'utf8').replace(/\r\n/g, '\n'));
  } else {
    fs.writeFileSync(
      path.join(stagingAssetsDir, 'portal.css'),
      'body{font-family:system-ui,sans-serif;margin:0;padding:1.5rem;background:#f8fafc;color:#0f172a}\n',
      'utf8',
    );
  }

  if (fs.existsSync(portalJsBundle)) {
    fs.copyFileSync(portalJsBundle, path.join(stagingAssetsDir, 'portal.js'));
  } else {
    fs.writeFileSync(path.join(stagingAssetsDir, 'portal.js'), '// progressive enhancement placeholder\n', 'utf8');
  }

  // Copy docs/assets/docs.css so relative ../assets/docs.css in compiled docs resolves inside dist/documentation
  const repoDocsCss = path.join(rootRealPath, 'docs', 'assets', 'docs.css');
  if (fs.existsSync(repoDocsCss)) {
    const docsAssetsDest = path.join(path.dirname(stagingAssetsDir), 'docs', 'assets');
    fs.mkdirSync(docsAssetsDest, { recursive: true });
    fs.writeFileSync(path.join(docsAssetsDest, 'docs.css'), fs.readFileSync(repoDocsCss, 'utf8').replace(/\r\n/g, '\n'));
  }
}

export function emitDeterministicBuild(options: {
  config: WindDocConfig;
  rootRealPath: string;
  outDirAbs: string;
  resolved: ResolvedProject;
  trace: TraceReport;
  diagnostics: Diagnostic[];
  clean?: boolean;
}): { manifest: BuildManifest; preservedLastGood: boolean } {
  const { outDirAbs } = options;
  const parent = path.dirname(outDirAbs);
  if (parent === outDirAbs) throw new Error('WindDoc output cannot be a filesystem root.');
  fs.mkdirSync(parent, { recursive: true });
  const stagingDir = fs.mkdtempSync(path.join(parent, '.winddoc-stage-'));
  try {
    const manifest = stageBuild(options, stagingDir);
    const preservedLastGood = publishBuild(stagingDir, outDirAbs, options.clean ?? false);
    return { manifest, preservedLastGood };
  } finally {
    fs.rmSync(stagingDir, { recursive: true, force: true });
  }
}

function stageBuild(
  options: Parameters<typeof emitDeterministicBuild>[0],
  stagingDir: string,
): BuildManifest {
  const { config, rootRealPath, resolved, trace, diagnostics } = options;
  const errorCount = diagnostics.filter((d) => d.severity === 'error').length;
  if (errorCount > 0) {
    throw new Error(`Refusing to emit build output while ${errorCount} validation error(s) exist.`);
  }

  const emittedFiles: BuildManifestFile[] = [];
  const outputPaths = new Set([
    'index.html', 'registry.html', 'trace.html', 'quality.html', 'manifest.json',
    'registry.json', 'graph.json', 'backlinks.json', 'trace.json', 'redirects.json',
    'diagnostics.json', 'assets/portal.css', 'assets/portal.js', 'docs/assets/docs.css',
  ]);
  for (const file of [...resolved.extractedByPath.keys(), ...(config.previewFiles ?? [])]) {
    if (outputPaths.has(file)) throw new Error(`Conflicting build output path: ${file}`);
    outputPaths.add(file);
  }
  const writeEmitted = (relOutPath: string, content: string | Buffer): void => {
    const posixRel = relOutPath.split(path.sep).join('/');
    const target = path.join(stagingDir, posixRel);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const buf = typeof content === 'string' ? Buffer.from(content, 'utf8') : content;
    fs.writeFileSync(target, buf);
    emittedFiles.push({
      path: posixRel,
      sha256: sha256Hex(buf),
      bytes: buf.byteLength,
    });
  };

  // Emit compiled source HTML files with resolved hrefs
  for (const doc of resolved.extractedByPath.values()) {
    const rewritten = cloneTreeWithResolvedHrefs(doc.tree, doc.relPath, resolved);
    writeEmitted(doc.relPath, renderOfflinePage(rewritten, doc.relPath, outputPaths));
  }
  for (const file of config.previewFiles ?? []) {
    const content = loadPreviewFile(rootRealPath, file);
    writeEmitted(file, typeof content === 'string' ? content : renderOfflinePage(content, file, outputPaths));
  }

  // Emit JSON IR artifacts
  writeEmitted('registry.json', stableJson(resolved.snapshot));
  writeEmitted(
    'graph.json',
    stableJson({
      schemaVersion: config.schemaVersion || SCHEMA_VERSION,
      nodes: [
        ...resolved.snapshot.documents.map((d) => ({ id: d.id, kind: d.type, status: d.status, title: d.title, path: d.path })),
        ...resolved.snapshot.entities.map((e) => ({ id: e.id, kind: e.kind, status: e.status, title: e.title, path: e.source.path, anchor: e.anchor })),
      ],
      edges: resolved.snapshot.edges,
    }),
  );
  writeEmitted('backlinks.json', stableJson(resolved.backlinks));
  writeEmitted('trace.json', stableJson(trace));
  writeEmitted('redirects.json', stableJson(resolved.redirects));
  writeEmitted('diagnostics.json', stableJson(diagnostics));

  // Copy portal assets and emit portal HTML pages
  ensurePortalAssets(path.join(stagingDir, 'assets'), rootRealPath);
  for (const assetRel of ['assets/portal.css', 'assets/portal.js', 'docs/assets/docs.css']) {
    const abs = path.join(stagingDir, assetRel);
    if (fs.existsSync(abs)) {
      const buf = fs.readFileSync(abs);
      emittedFiles.push({ path: assetRel, sha256: sha256Hex(buf), bytes: buf.byteLength });
    }
  }

  writeEmitted('index.html', renderOverviewPage(resolved, trace));
  writeEmitted('registry.html', renderRegistryPage(resolved));
  writeEmitted('trace.html', renderTracePage(trace));
  writeEmitted('quality.html', renderQualityPage(diagnostics, emittedFiles));

  emittedFiles.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));

  const hashPayload = [
    config.schemaVersion || SCHEMA_VERSION,
    GENERATOR_VERSION,
    resolved.snapshot.sourceRevision,
    ...emittedFiles.map((f) => `${f.path}:${f.sha256}:${f.bytes}`),
  ].join('\n');

  const manifest: BuildManifest = {
    schemaVersion: config.schemaVersion || SCHEMA_VERSION,
    generatorVersion: GENERATOR_VERSION,
    sourceRevision: resolved.snapshot.sourceRevision,
    buildHash: sha256Hex(hashPayload),
    inputDocCount: resolved.snapshot.documents.length,
    entityCount: resolved.snapshot.entities.length,
    edgeCount: resolved.snapshot.edges.length,
    files: emittedFiles,
  };

  writeEmitted('manifest.json', stableJson(manifest));
  checkOfflineOutput(stagingDir, emittedFiles.map((file) => file.path));
  return manifest;
}

function publishBuild(staging: string, output: string, clean: boolean): boolean {
  const base = path.join(path.dirname(output), `.${path.basename(output)}`);
  const backup = `${base}.last-good`;
  const lock = `${base}.publish-lock`;
  fs.mkdirSync(lock);
  try {
    if (!fs.existsSync(output) && fs.existsSync(backup)) fs.renameSync(backup, output);
    const hadOutput = fs.existsSync(output);
    if (hadOutput) {
      const stats = fs.lstatSync(output);
      if (!stats.isDirectory() || stats.isSymbolicLink() ||
          (!fs.existsSync(path.join(output, 'manifest.json')) && fs.readdirSync(output).length)) {
        throw new Error(`Refusing to overwrite non-WindDoc output: ${output}`);
      }
      fs.rmSync(backup, { recursive: true, force: true });
      fs.renameSync(output, backup);
    }
    try {
      fs.renameSync(staging, output);
    } catch (error) {
      if (hadOutput) fs.renameSync(backup, output);
      throw error;
    }
    if (clean) fs.rmSync(backup, { recursive: true, force: true });
    return hadOutput && !clean;
  } finally {
    fs.rmdirSync(lock);
  }
}
