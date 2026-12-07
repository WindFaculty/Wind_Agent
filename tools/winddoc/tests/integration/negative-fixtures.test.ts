import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { validateProject, type WindDocConfig } from '@winddoc/core';

const invalidDir = path.resolve(import.meta.dirname, '../../fixtures/invalid');

function validateSingleNegative(fileName: string, strictLifecycle = false) {
  const cfg: WindDocConfig = {
    schemaVersion: '1.0.0',
    rootDir: invalidDir,
    include: [fileName],
    exclude: [],
    outDir: path.join(os.tmpdir(), 'winddoc-unused-out'),
    strictLifecycle,
  };
  return validateProject(cfg, invalidDir, { sourceRevision: 'neg-test' });
}

describe('TC-DOC-001..014 · Negative & security fixtures fail deterministically', () => {
  const expected: Array<{ file: string; code: string; strict?: boolean }> = [
    { file: '01-missing-meta.html', code: 'WD_META_MISSING_OWNER' },
    { file: '02-duplicate-uid.html', code: 'WD_DUPLICATE_ENTITY_UID' },
    { file: '03-bad-uid-format.html', code: 'WD_BAD_ENTITY_UID' },
    { file: '04-unresolved-ref.html', code: 'WD_UNRESOLVED_REF' },
    { file: '05-invalid-relation-kind.html', code: 'WD_INVALID_RELATION_TARGET' },
    { file: '06-dependency-cycle.html', code: 'WD_DEPENDENCY_CYCLE' },
    { file: '07-broken-fragment.html', code: 'WD_BROKEN_FRAGMENT' },
    { file: '08-approved-draft-target.html', code: 'WD_APPROVED_DEPENDS_ON_DRAFT', strict: true },
    { file: '09-source-script-xss.html', code: 'WD_FORBIDDEN_TAG' },
    { file: '10-unsafe-url-scheme.html', code: 'WD_UNSAFE_URL_SCHEME' },
    { file: '11-external-asset-fetch.html', code: 'WD_EXTERNAL_RESOURCE_FETCH' },
    { file: '12-secret-pattern.html', code: 'WD_SECRET_PATTERN' },
    { file: '13-malicious-svg-oversized.html', code: 'WD_UNSAFE_SVG_ELEMENT' },
    { file: '14-path-traversal-symlink.html', code: 'WD_LINK_PATH_TRAVERSAL' },
  ];

  for (const tc of expected) {
    it(`rejects ${tc.file} with ${tc.code}`, () => {
      const res = validateSingleNegative(tc.file, tc.strict ?? false);
      expect(res.valid).toBe(false);
      expect(res.exitCode).toBe(1);
      expect(res.diagnostics.some((d) => d.code === tc.code && d.severity === 'error')).toBe(true);
    });
  }

  it('detects inline event handler in 09-source-script-xss.html', () => {
    const res = validateSingleNegative('09-source-script-xss.html');
    expect(res.diagnostics.some((d) => d.code === 'WD_INLINE_EVENT_HANDLER')).toBe(true);
  });

  it('rejects oversized document exceeding maxBytesPerDoc', () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-size-'));
    try {
      const huge = path.join(tmp, 'huge.html');
      fs.writeFileSync(
        huge,
        `<!doctype html><html lang="vi"><head><meta charset="utf-8"><meta name="winddoc:id" content="DOC-HUGE-001"><meta name="winddoc:type" content="research"><meta name="winddoc:status" content="draft"><meta name="winddoc:owner" content="qa"><meta name="winddoc:revision" content="1"><title>Huge</title></head><body><main><p>${'A'.repeat(4000)}</p></main></body></html>`,
        'utf8',
      );
      const res = validateProject(
        {
          schemaVersion: '1.0.0',
          rootDir: tmp,
          include: ['*.html'],
          exclude: [],
          outDir: path.join(tmp, 'out'),
          maxBytesPerDoc: 1500,
        },
        tmp,
      );
      expect(res.valid).toBe(false);
      expect(res.diagnostics.some((d) => d.code === 'WD_FILE_TOO_LARGE')).toBe(true);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  it('rejects directory symlink/junction escaping workspace root', () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-sym-'));
    const rootDir = path.join(tmp, 'root');
    const outsideDir = path.join(tmp, 'outside');
    fs.mkdirSync(rootDir, { recursive: true });
    fs.mkdirSync(outsideDir, { recursive: true });
    fs.writeFileSync(path.join(outsideDir, 'leak.html'), '<!doctype html><html><body>leak</body></html>', 'utf8');

    try {
      const linkPath = path.join(rootDir, 'escape-link');
      fs.symlinkSync(outsideDir, linkPath, process.platform === 'win32' ? 'junction' : 'dir');
      const res = validateProject(
        {
          schemaVersion: '1.0.0',
          rootDir,
          include: ['**/*.html'],
          exclude: [],
          outDir: path.join(tmp, 'out'),
        },
        tmp,
      );
      expect(res.valid).toBe(false);
      expect(res.diagnostics.some((d) => d.code === 'WD_SYMLINK_ESCAPE')).toBe(true);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
