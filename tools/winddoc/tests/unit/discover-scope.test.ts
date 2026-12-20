import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { discoverHtmlFiles, type WindDocConfig } from '@winddoc/core';

let tmp: string | null = null;
afterEach(() => {
  if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
  tmp = null;
});

function setup(): { root: string; outside: string } {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-scope-'));
  const root = path.join(tmp, 'root');
  const outside = path.join(tmp, 'outside');
  fs.mkdirSync(path.join(root, 'proj'), { recursive: true });
  fs.mkdirSync(outside, { recursive: true });
  fs.writeFileSync(
    path.join(root, 'proj', 'a.html'),
    '<!doctype html><html><body><p>a</p></body></html>',
    'utf8',
  );
  return { root, outside };
}

function configFor(root: string): WindDocConfig {
  return {
    schemaVersion: '1.0.0',
    rootDir: root,
    include: ['proj/**/*.html'],
    exclude: [],
    outDir: path.join(root, 'out'),
  };
}

function addEscapeLink(linkPath: string, target: string): void {
  fs.symlinkSync(target, linkPath, process.platform === 'win32' ? 'junction' : 'dir');
}

describe('discovery scope pruning', () => {
  it('skips directories that cannot contain included files', () => {
    const { root, outside } = setup();
    fs.mkdirSync(path.join(root, 'outside'));
    addEscapeLink(path.join(root, 'outside', 'escape-link'), outside);

    const res = discoverHtmlFiles(configFor(root), root);

    expect(res.files.map((f) => f.relPath)).toEqual(['proj/a.html']);
    expect(res.diagnostics.some((d) => d.code === 'WD_SYMLINK_ESCAPE')).toBe(false);
  });

  it('still reports escaping symlinks inside include scope', () => {
    const { root, outside } = setup();
    addEscapeLink(path.join(root, 'proj', 'escape-link'), outside);

    const res = discoverHtmlFiles(configFor(root), root);

    expect(res.diagnostics.some((d) => d.code === 'WD_SYMLINK_ESCAPE')).toBe(true);
  });
});
