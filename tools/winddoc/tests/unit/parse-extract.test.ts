import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { extractDocument, parseHtmlFile, stringifyHast } from '@winddoc/core';

const validDir = path.resolve(import.meta.dirname, '../../fixtures/valid');

describe('POC-DOC-001 · Parser & HAST round-trip', () => {
  it('preserves UTF-8 Vietnamese text, IDs, source locations, and round-trip structure', () => {
    const file = path.join(validDir, '01-req.html');
    const parsed = parseHtmlFile('01-req.html', file);
    expect(parsed.parseDiagnostics).toHaveLength(0);

    const extracted = extractDocument(parsed);
    expect(extracted.documentRecord?.id).toBe('DOC-REQ-001');
    expect(extracted.entities.map((e) => e.id)).toEqual([
      'REQ-AGT-001',
      'REQ-AGT-002',
      'REQ-AGT-003',
      'NFR-AGT-001',
    ]);
    expect(extracted.entities[0]!.source.line).toBeGreaterThan(10);
    expect(extracted.entities[1]!.title).toContain('Hủy tác vụ đang chạy');

    const roundTrip = stringifyHast(parsed.tree);
    expect(roundTrip).toContain('id="REQ-AGT-002"');
    expect(roundTrip).toContain('Hủy tác vụ đang chạy');
    expect(roundTrip).toContain('data-ref="DES-AGT-001"');
  });

  it('reports parse5 syntax errors with line and column on malformed HTML without silent repair', () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-parse-'));
    try {
      const badFile = path.join(tmp, 'malformed.html');
      fs.writeFileSync(
        badFile,
        '<!doctype html><html lang="vi"><head><meta charset="utf-8"><title>Bad</title></head><body><p id="a" id="b">Unclosed<div></body></html>',
        'utf8',
      );
      const parsed = parseHtmlFile('malformed.html', badFile);
      expect(parsed.parseDiagnostics.length).toBeGreaterThan(0);
      expect(parsed.parseDiagnostics[0]!.gate).toBe('Q01');
      expect(parsed.parseDiagnostics[0]!.line).toBeGreaterThan(0);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
