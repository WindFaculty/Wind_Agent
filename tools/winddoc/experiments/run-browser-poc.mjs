import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [dependencyRoot, coreReport, browserExecutable] = process.argv.slice(2);
const modules = path.join(dependencyRoot, 'node_modules');
const { chromium } = await import(pathToFileURL(path.join(modules, 'playwright', 'index.mjs')));
const { default: graphology } = await import(pathToFileURL(path.join(modules, 'graphology', 'dist', 'graphology.cjs.js')));
const { fixtureDirectory } = JSON.parse(fs.readFileSync(coreReport, 'utf8').replace(/^\uFEFF/, ''));
const results = [];

async function check(poc, test) {
  try {
    const observed = await test();
    const passed = observed.meetsRecallTarget !== false;
    results.push({ poc, result: passed ? 'PASS' : 'FAIL', observed });
    if (!passed) process.exitCode = 1;
  } catch (error) {
    results.push({ poc, result: 'FAIL', observed: error.message });
    process.exitCode = 1;
  }
}

const browser = await chromium.launch({ executablePath: browserExecutable });
try {
  await check('005', async () => {
    const context = await browser.newContext({ javaScriptEnabled: false, offline: true });
    try {
      const page = await context.newPage();
      const external = [];
      const failed = [];
      page.on('request', (request) => {
        if (request.url().startsWith('http')) external.push(request.url());
      });
      page.on('requestfailed', (request) => failed.push(request.url()));
      await page.goto(pathToFileURL(path.join(fixtureDirectory, 'corpus', 'dist', 'index.html')).href);
      for (const target of ['registry.html', 'quality.html', 'index.html', 'docs/0.html']) {
        await page.locator(`a[href="${target}"]`).first().click();
        await page.waitForURL((url) => url.pathname.endsWith('/' + target));
        assert.ok(await page.locator('body').innerText());
      }
      assert.deepEqual(external, []);
      assert.deepEqual(failed, []);
      return { views: ['Registry', 'Quality', 'Reader'], javaScript: false, networkRequests: external.length };
    } finally {
      await context.close();
    }
  });

  await check('006', () => {
    const snapshot = JSON.parse(fs.readFileSync(path.join(fixtureDirectory, 'scale', 'dist', 'registry.json'), 'utf8'));
    const graph = new graphology.MultiDirectedGraph();
    for (const record of snapshot.entities) graph.addNode(record.id);
    for (const edge of snapshot.edges.filter((edge) => edge.assertion === 'authored')) {
      graph.addDirectedEdge(edge.from, edge.to);
    }
    assert.deepEqual([graph.order, graph.size], [5000, 15000]);
    const actual = graph.inNeighbors('DEF-PERF-100').sort();
    assert.deepEqual(actual, ['DEF-PERF-5097', 'DEF-PERF-5098', 'DEF-PERF-5099']);
    return { nodes: graph.order, edges: graph.size, inboundAtDepth1: actual };
  });

  await check('007', async () => {
    const topics = [
      ['hàng đợi', 'hang doi', 'queue'],
      ['hủy tác vụ', 'huy tac vu', 'cancellation'],
      ['nhật ký', 'nhat ky', 'logging'],
      ['bộ nhớ', 'bo nho', 'memory'],
      ['giao diện', 'giao dien', 'interface'],
      ['hiệu năng', 'hieu nang', 'performance'],
      ['truy vết', 'truy vet', 'traceability'],
      ['phê duyệt', 'phe duyet', 'approval'],
      ['kiểm thử', 'kiem thu', 'testing'],
      ['phục hồi', 'phuc hoi', 'recovery'],
    ];
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-pagefind-'));
    const cases = [];
    for (const [index, [vi, normalized, en]] of topics.entries()) {
      const names = { vi: `vi-${index}.html`, en: `en-${index}.html` };
      for (const [lang, title] of Object.entries({ vi, en })) {
        fs.writeFileSync(path.join(root, names[lang]), `<!doctype html><html lang="${lang}"><head><meta charset="utf-8"><title>${title}</title></head><body><main><h1>${title}</h1></main></body></html>`);
      }
      cases.push({ query: vi, lang: 'vi', target: names.vi, group: 'vi-accented' },
        { query: normalized, lang: 'vi', target: names.vi, group: 'vi-unaccented' },
        { query: en, lang: 'en', target: names.en, group: 'en' });
    }
    const pagefindManifest = JSON.parse(fs.readFileSync(path.join(modules, 'pagefind', 'package.json'), 'utf8'));
    const entry = typeof pagefindManifest.bin === 'string' ? pagefindManifest.bin : pagefindManifest.bin.pagefind;
    execFileSync(process.execPath, [path.join(modules, 'pagefind', entry), '--site', root], { encoding: 'utf8' });

    const server = http.createServer((request, response) => {
      const relative = new URL(request.url, 'http://127.0.0.1').pathname.slice(1);
      const target = path.resolve(root, relative);
      if (!target.startsWith(root + path.sep) || !fs.existsSync(target) || !fs.statSync(target).isFile()) {
        response.writeHead(404).end();
        return;
      }
      const mime = { '.js': 'text/javascript', '.json': 'application/json', '.html': 'text/html', '.wasm': 'application/wasm' };
      response.writeHead(200, { 'content-type': mime[path.extname(target)] ?? 'application/octet-stream' });
      fs.createReadStream(target).pipe(response);
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const context = await browser.newContext();
    try {
      const page = await context.newPage();
      const details = [];
      for (const group of ['vi', 'en']) {
        await page.goto(`http://127.0.0.1:${server.address().port}/${group}-0.html`);
        details.push(...await page.evaluate(async (checks) => {
          const search = await import('/pagefind/pagefind.js');
          await search.init();
          const observed = [];
          for (const entry of checks) {
            const result = await search.search(entry.query);
            const top = await Promise.all(result.results.slice(0, 5).map((item) => item.data()));
            observed.push({ ...entry, hit: top.some((item) => item.url.endsWith('/' + entry.target)) });
          }
          return observed;
        }, cases.filter((entry) => entry.lang === group)));
      }
      const hits = details.filter((entry) => entry.hit).length;
      const breakdown = Object.fromEntries(['vi-accented', 'vi-unaccented', 'en'].map((group) => [
        group, details.filter((entry) => entry.group === group && entry.hit).length,
      ]));
      return { pagefind: pagefindManifest.version, cases: details.length, hits, recallAt5: hits / details.length,
        meetsRecallTarget: hits >= 27, breakdown, details };
    } finally {
      await context.close();
      server.close();
    }
  });
} finally {
  await browser.close();
}
console.log(JSON.stringify({ node: process.version, browser: browser.version(), results }, null, 2));
