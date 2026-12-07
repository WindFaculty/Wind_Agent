import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { analyzeImpact, getByUid, parseHtmlFile, stringifyHast, validateProject } from '../packages/core/dist/index.js';

const workspace = fileURLToPath(new URL('..', import.meta.url));
const requireCore = createRequire(path.join(workspace, 'packages', 'core', 'package.json'));
const parse5 = await import(pathToFileURL(requireCore.resolve('parse5')));
const cli = path.join(workspace, 'packages', 'cli', 'dist', 'index.js');
const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-poc-'));
const results = [];
const revision = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: workspace, encoding: 'utf8' }).stdout.trim();
const tag = (id, content = 'Tiếng Việt có dấu', attributes = '') =>
  `<section id="${id}" data-type="${id.split('-')[0].toLowerCase()}" data-status="approved" ${attributes}><h2>${id}</h2><p>${content}</p></section>`;
const ref = (id, relation = 'references') => `<a data-ref="${id}" data-relation="${relation}">${id}</a>`;
const html = (id, content, owner = '<meta name="winddoc:owner" content="test">', extra = '') =>
  `<!doctype html>
<html lang="vi"><head><meta charset="utf-8"><title>${id}</title>
<meta name="winddoc:id" content="${id}"><meta name="winddoc:type" content="planning">
<meta name="winddoc:status" content="approved"><meta name="winddoc:revision" content="1">${owner}
${extra}</head><body><main id="${id}" data-type="document">
${content}
</main></body></html>`;
const hash = (file) => createHash('sha256').update(fs.readFileSync(file)).digest('hex');

function fixture(name, files) {
  const root = path.join(temp, name);
  const sources = path.join(root, 'docs');
  fs.mkdirSync(sources, { recursive: true });
  for (const [filename, content] of Object.entries(files)) {
    fs.writeFileSync(path.join(sources, filename), content, 'utf8');
  }
  const config = { schemaVersion: '1.0.0', rootDir: '.', include: ['docs/**/*.html'], exclude: [], outDir: 'dist' };
  const configPath = path.join(root, 'winddoc.config.json');
  fs.writeFileSync(configPath, JSON.stringify(config));
  return { root, sources, config, configPath, out: path.join(root, 'dist') };
}

function command(project, action, args = [], expectedExit = 0) {
  const stats = 'data:text/javascript,' + encodeURIComponent(
    'process.on("exit", () => console.error("WINDDOC_MAX_RSS_KIB=" + process.resourceUsage().maxRSS))',
  );
  const child = spawnSync(process.execPath, ['--import', stats, cli, action, ...args, '--config', project.configPath, '--format', 'json'], {
    cwd: workspace, encoding: 'utf8', timeout: 60000,
  });
  assert.equal(child.status, expectedExit, [child.stdout, child.stderr].filter(Boolean).join('\n'));
  return { ...JSON.parse(child.stdout), peakRssKiB: Number(/WINDDOC_MAX_RSS_KIB=(\d+)/.exec(child.stderr)?.[1]) };
}

function check(poc, name, test) {
  try {
    results.push({ poc, name, result: 'PASS', observed: test() });
  } catch (error) {
    results.push({ poc, name, result: 'FAIL', observed: error.message });
    process.exitCode = 1;
  }
}

const corpus = fixture('corpus', Object.fromEntries(Array.from({ length: 6 }, (_, page) => [
  `${page}.html`, html(`DOC-POC-10${page}`, Array.from({ length: 4 }, (_, index) => {
    const number = String(100 + page * 4 + index);
    return tag(`DEF-POC-${number}`, page === 0 && index === 0 ? ref('DEF-POC-999') : undefined,
      page === 1 && index === 0 ? 'data-aliases="DEF-POC-999"' : '');
  }).join('\n')),
])));

check('001', 'Vietnamese, coordinates and semantic round trip on six files', () => {
  for (const file of fs.readdirSync(corpus.sources)) {
    const parsed = parseHtmlFile(file, path.join(corpus.sources, file));
    const page = Number.parseInt(file, 10);
    const firstId = `DEF-POC-${100 + page * 4}`;
    const extracted = validateProject(corpus.config, corpus.root).resolved.entitiesById.get(firstId);
    assert.equal(parsed.parseDiagnostics.length, 0);
    assert.deepEqual([extracted.source.line, extracted.source.column], [6, 1]);
    const rendered = stringifyHast(parsed.tree);
    assert.match(rendered, /Tiếng Việt có dấu/);
    assert.ok(rendered.includes(`id="${firstId}" data-type="def" data-status="approved"`));
  }
  return '6/6 coordinates matched line 6, column 1';
});

check('001', 'direct parse5 agrees with HAST section locations and detects malformed syntax', () => {
  const find = (node, predicate) => {
    if (predicate(node)) return node;
    for (const child of node.childNodes ?? []) {
      const found = find(child, predicate);
      if (found) return found;
    }
  };
  for (const file of fs.readdirSync(corpus.sources)) {
    const parsed = parseHtmlFile(file, path.join(corpus.sources, file));
    const direct = parse5.parse(parsed.normalizedText, { sourceCodeLocationInfo: true });
    const section = find(direct, (node) => node.tagName === 'section');
    assert.deepEqual([section.sourceCodeLocation.startLine, section.sourceCodeLocation.startCol], [6, 1]);
    const original = section.attrs.map(({ name, value }) => [name, value]).sort();
    for (const serialized of [parse5.serialize(direct), stringifyHast(parsed.tree)]) {
      const reparsed = find(parse5.parse(serialized), (node) => node.tagName === 'section');
      assert.deepEqual(reparsed.attrs.map(({ name, value }) => [name, value]).sort(), original);
    }
  }
  const errors = [];
  parse5.parse(html('DOC-POC-200', '<div title="'), { onParseError: (error) => errors.push(error.code) });
  assert.ok(errors.includes('eof-in-tag'));
  return { directSectionPositions: 6, parseError: 'eof-in-tag' };
});

function negative(poc, name, content, code, args = []) {
  check(poc, name, () => {
    const project = fixture(name, { 'case.html': content });
    const result = command(project, 'validate', args, 1);
    assert.ok(result.diagnostics.some((d) => d.code === code), JSON.stringify(result.diagnostics));
    assert.equal(fs.existsSync(project.out), false);
    return result.diagnostics.map(({ code, line, column }) => ({ code, line, column }));
  });
}
negative('001', 'invalid-html', html('DOC-POC-200', '<div title="'), 'WD_HTML_PARSE_EOF_IN_TAG');
negative('002', 'missing-owner', html('DOC-POC-200', '', ''), 'WD_META_MISSING_OWNER');
negative('002', 'unexpected-authoring-field',
  html('DOC-POC-200', '', undefined, '<meta name="winddoc:unexpected" content="test">'),
  'WD_META_UNKNOWN_FIELD');

check('002', 'two clean CLI builds produce matching registry and manifest', () => {
  command(corpus, 'build', ['--clean']);
  const first = Object.fromEntries(['registry.json', 'manifest.json'].map((file) => [file, hash(path.join(corpus.out, file))]));
  const snapshot = JSON.parse(fs.readFileSync(path.join(corpus.out, 'registry.json'), 'utf8'));
  assert.equal(snapshot.documents.length, 6);
  assert.equal(snapshot.entities.length, 24);
  command(corpus, 'build', ['--clean']);
  for (const [file, digest] of Object.entries(first)) assert.equal(hash(path.join(corpus.out, file)), digest);
  return first;
});

check('003', 'rename preserves UID and updates generated href, alias and backlinks', () => {
  fs.renameSync(path.join(corpus.sources, '1.html'), path.join(corpus.sources, 'moved.html'));
  command(corpus, 'build', ['--clean']);
  const authored = fs.readFileSync(path.join(corpus.out, 'docs', '0.html'), 'utf8');
  assert.ok(authored.includes('href="moved.html#DEF-POC-104"'));
  const redirects = JSON.parse(fs.readFileSync(path.join(corpus.out, 'redirects.json'), 'utf8'));
  const backlinks = JSON.parse(fs.readFileSync(path.join(corpus.out, 'backlinks.json'), 'utf8'));
  assert.ok(redirects.some((r) => r.alias === 'DEF-POC-999' && r.targetId === 'DEF-POC-104' && r.targetPath === 'docs/moved.html'));
  assert.equal(backlinks['DEF-POC-104'].length, 1);
  return { redirects, backlinkCount: 1 };
});
negative('003', 'duplicate', html('DOC-POC-200', tag('DEF-POC-201') + tag('DEF-POC-201')), 'WD_DUPLICATE_ENTITY_UID');
negative('003', 'bad-id', html('DOC-POC-200', tag('DEF-POC-2')), 'WD_BAD_ENTITY_UID');
negative('003', 'unresolved', html('DOC-POC-200', tag('DEF-POC-201', ref('DEF-POC-202'))), 'WD_UNRESOLVED_REF');
negative('003', 'bad-relation', html('DOC-POC-200', tag('REQ-POC-201', ref('SRC-POC-202', 'specified-by')) + tag('SRC-POC-202')), 'WD_INVALID_RELATION_TARGET');
negative('003', 'cycle', html('DOC-POC-200', tag('MOD-POC-201', ref('MOD-POC-202', 'depends-on')) + tag('MOD-POC-202', ref('MOD-POC-201', 'depends-on'))), 'WD_DEPENDENCY_CYCLE');

check('004', 'CLI summary and core trace distinguish planned, pass, skipped and stale evidence', () => {
  const req = tag('REQ-POC-200', ref('TC-POC-200', 'verified-by'));
  const trace = fixture('trace', { 'trace.html': html('DOC-POC-200', req + tag('TC-POC-200')) });
  const validate = () => validateProject(trace.config, trace.root, { sourceRevision: 'worktree' });
  const digest = validate().resolved.entitiesById.get('REQ-POC-200').hash;
  const report = () => {
    const actual = command(trace, 'report', ['--scope', 'G1']);
    const { trace: report } = validate();
    assert.deepEqual(actual.traceSummary, report.summary);
    return report.rows[0].verificationStatus;
  };
  const observed = { planned: report() };
  for (const [name, result, commit, docHash] of [
    ['pass', 'pass', 'worktree', digest],
    ['skipped', 'skipped', 'worktree', digest],
    ['staleHash', 'pass', 'worktree', '0'.repeat(64)],
    ['staleCommit', 'pass', 'f'.repeat(40), digest],
  ]) {
    fs.writeFileSync(path.join(trace.sources, 'trace.html'), html('DOC-POC-200', req + tag('TC-POC-200') +
      tag('EVD-POC-200', 'Fixture', `data-test-id="TC-POC-200" data-result="${result}" data-code-commit="${commit}" data-doc-hash="${docHash}" data-run-id="run-1"`)));
    observed[name] = report();
  }
  assert.deepEqual(observed, { planned: 'planned', pass: 'pass', skipped: 'planned', staleHash: 'stale', staleCommit: 'stale' });
  return observed;
});

check('008', 'CLI context includes approved provenance, tracks unknown UID and obeys budget', () => {
  const project = fixture('context', { 'context.html': html('DOC-POC-200',
    tag('DEF-POC-201') + tag('DEF-POC-202', 'Draft').replace('data-status="approved"', 'data-status="draft"')) });
  const response = command(project, 'context', ['DEF-POC-201', 'DEF-POC-202', 'DEF-POC-999', '--max-tokens', '50', '--approved-only']);
  assert.deepEqual(response.sections.map((section) => section.id), ['DEF-POC-201']);
  assert.deepEqual(response.omittedIds, ['DEF-POC-202']);
  assert.deepEqual(response.unresolvedIds, ['DEF-POC-999']);
  assert.ok(response.usedTokens <= 50);
  assert.equal(response.sections[0].path, 'docs/context.html');
  return response;
});

const performanceFiles = Object.fromEntries(Array.from({ length: 500 }, (_, page) => [
  `${page}.html`, html(`DOC-PERF-${100 + page}`, Array.from({ length: 10 }, (_, slot) => {
    const number = 100 + page * 10 + slot;
    return tag(`DEF-PERF-${number}`, [1, 2, 3].map((offset) =>
      ref(`DEF-PERF-${100 + (number - 100 + offset) % 5000}`)).join(''));
  }).join('\n')),
]));
const scale = fixture('scale', performanceFiles);
check('009', 'Windows clean build on 500 documents, 5000 entities and 15000 authored edges', () => {
  const durations = [];
  const digests = [];
  const peaks = [];
  for (let run = 0; run < 3; run++) {
    const start = performance.now();
    peaks.push(command(scale, 'build', ['--clean']).peakRssKiB);
    durations.push(Math.round(performance.now() - start));
    digests.push(hash(path.join(scale.out, 'manifest.json')));
  }
  const snapshot = JSON.parse(fs.readFileSync(path.join(scale.out, 'registry.json'), 'utf8'));
  assert.deepEqual([snapshot.documents.length, snapshot.entities.length, snapshot.edges.filter((e) => e.assertion === 'authored').length], [500, 5000, 15000]);
  assert.equal(new Set(digests).size, 1);
  assert.ok(Math.max(...durations) <= 15000, JSON.stringify(durations));
  assert.ok(peaks.every((peak) => peak > 0 && peak <= 1024 * 1024), JSON.stringify(peaks));
  return { durationsMs: durations, peakRssKiB: peaks, manifestSha256: digests[0] };
});
check('007', 'core exact UID lookup finds all 30 expected records', () => {
  const snapshot = JSON.parse(fs.readFileSync(path.join(scale.out, 'registry.json'), 'utf8'));
  for (let index = 0; index < 30; index++) {
    const id = `DEF-PERF-${100 + 167 * index}`;
    const lookup = getByUid(snapshot, id);
    assert.equal(lookup.item?.id, id);
  }
  return { hits: 30, queries: 30, interface: 'core getByUid' };
});
check('006', 'core directed impact agrees with known predecessors at depth 1 and caps output', () => {
  const snapshot = JSON.parse(fs.readFileSync(path.join(scale.out, 'registry.json'), 'utf8'));
  const roots = ['DEF-PERF-100'];
  const options = { depth: 1, relationTypes: ['references'] };
  const result = analyzeImpact(snapshot, roots, { ...options, limit: 5 });
  assert.deepEqual(result.affected.map((node) => node.id), ['DEF-PERF-5097', 'DEF-PERF-5098', 'DEF-PERF-5099']);
  const capped = analyzeImpact(snapshot, roots, { ...options, limit: 2 });
  assert.equal(capped.affected.length, 2);
  assert.equal(capped.truncated, true);
  return { affected: result.affected.map((node) => node.id), truncatedAt: capped.affected.length };
});
negative('009', 'broken-fragment', html('DOC-POC-200', '<a href="#missing">Missing</a>'), 'WD_BROKEN_FRAGMENT');
negative('009', 'draft-design', html('DOC-POC-200', tag('REQ-POC-201', ref('DES-POC-202', 'specified-by')) +
  tag('DES-POC-202').replace('data-status="approved"', 'data-status="draft"')), 'WD_APPROVED_DEPENDS_ON_DRAFT', ['--strict-lifecycle']);

console.log(JSON.stringify({ revision, platform: process.platform, arch: process.arch, node: process.version, fixtureDirectory: temp, results }, null, 2));
