import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { loadQueryProject, type WindDocConfig } from '@winddoc/core';

const PAGE = (title: string) => `<!doctype html>
<html lang="vi">
<head>
  <meta charset="utf-8">
  <meta name="winddoc:id" content="DOC-A-001">
  <meta name="winddoc:type" content="requirement">
  <meta name="winddoc:status" content="approved">
  <meta name="winddoc:owner" content="tester">
  <meta name="winddoc:revision" content="1">
  <title>${title}</title>
</head>
<body><main>
  <h1>${title}</h1>
  <section id="REQ-A-001" data-type="requirement" data-status="approved">
    <h2>${title}</h2>
    <p>Body text.</p>
  </section>
</main></body>
</html>`;

let root: string;
let config: WindDocConfig;
let docPath: string;
let cachePath: string;

beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-cache-'));
  fs.mkdirSync(path.join(root, 'docs'));
  docPath = path.join(root, 'docs', 'a.html');
  fs.writeFileSync(docPath, PAGE('Real Title'), 'utf8');
  config = {
    schemaVersion: '1.0.0',
    rootDir: root,
    include: ['docs/**/*.html'],
    exclude: [],
    outDir: path.join(root, 'out'),
  };
  cachePath = path.join(root, '.winddoc', 'cache', 'query-ir.json');
});

afterEach(() => {
  fs.rmSync(root, { recursive: true, force: true });
});

function query(): string {
  const res = loadQueryProject(config, root, { cache: true, sourceRevision: 'test' });
  const entity = res.snapshot.entities.find((e) => e.id === 'REQ-A-001');
  expect(entity).toBeDefined();
  return entity!.title;
}

describe('query snapshot cache', () => {
  it('reuses the cached snapshot while sources are unchanged', () => {
    expect(query()).toBe('Real Title');
    expect(fs.existsSync(cachePath)).toBe(true);

    const cached = JSON.parse(fs.readFileSync(cachePath, 'utf8'));
    cached.snapshot.entities[0].title = 'FROM CACHE';
    fs.writeFileSync(cachePath, JSON.stringify(cached), 'utf8');

    expect(query()).toBe('FROM CACHE');
  });

  it('rebuilds when a source file changes', () => {
    expect(query()).toBe('Real Title');
    const future = new Date(Date.now() + 60_000);
    fs.utimesSync(docPath, future, future);

    expect(query()).toBe('Real Title');
    const cached = JSON.parse(fs.readFileSync(cachePath, 'utf8'));
    expect(cached.snapshot.entities[0].title).toBe('Real Title');
  });

  it('ignores a corrupt cache file', () => {
    expect(query()).toBe('Real Title');
    fs.writeFileSync(cachePath, 'not json', 'utf8');

    expect(query()).toBe('Real Title');
  });
});
