import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { buildProject, loadConfig, validateProject } from '@winddoc/core';

const fixtures = path.resolve(import.meta.dirname, '../../fixtures/valid');

describe('D1 source, reference and offline output gates', () => {
  let workspace: string;
  let source: string;
  let output: string;

  beforeEach(() => {
    workspace = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-d1-'));
    source = path.join(workspace, 'source');
    output = path.join(workspace, 'output');
    fs.cpSync(fixtures, source, { recursive: true });
  });

  afterEach(() => {
    fs.rmSync(workspace, { recursive: true, force: true });
  });

  function edit(file: string, text: string, replacement: string): void {
    const absolute = path.join(source, file);
    const before = fs.readFileSync(absolute, 'utf8');
    expect(before).toContain(text);
    fs.writeFileSync(absolute, before.replace(text, replacement));
  }

  function validate() {
    const { config } = loadConfig(path.join(source, 'winddoc.config.json'));
    return validateProject(config, source, { sourceRevision: 'fixture' });
  }

  function build(previewFiles?: string[]) {
    const { config } = loadConfig(path.join(source, 'winddoc.config.json'));
    if (previewFiles) {
      config.previewFiles = previewFiles;
      config.exclude.push(...previewFiles);
    }
    return buildProject(config, source, { outDir: output, sourceRevision: 'fixture' });
  }

  it('rejects unknown WindDoc HTML metadata with source coordinates', () => {
    edit('00-gov.html', '</head>', '<meta name="winddoc:unexpected" content="sample">\n</head>');
    const result = validate();
    expect(result.exitCode).toBe(1);
    expect(result.diagnostics).toContainEqual(expect.objectContaining({
      code: 'WD_UNKNOWN_METADATA', file: '00-gov.html', line: 11, column: 1,
    }));
  });

  it.each(['00-gov.html', '05-test.html'])('detects a shared document/entity UID in %s', (file) => {
    edit(file, '</main>', '<section id="DOC-REQ-001" data-type="definition"><h2>Example</h2></section></main>');
    const result = validate();
    expect(result.exitCode).toBe(1);
    expect(result.diagnostics).toContainEqual(expect.objectContaining({ code: 'WD_DOC_ENTITY_UID_COLLISION' }));
  });

  it('retains both rendered links and emits one edge and backlink per relation', () => {
    edit('00-gov.html', '</a>', '</a><a data-ref="DEF-GOV-001" data-relation="references">See also</a>');
    const result = build();
    expect(result.valid).toBe(true);
    expect(result.manifest?.edgeCount).toBe(51);
    const registry = JSON.parse(fs.readFileSync(path.join(output, 'registry.json'), 'utf8'));
    expect(registry.edges.filter((edge: { from: string; to: string }) =>
      edge.from === 'TASK-GOV-001' && edge.to === 'DEF-GOV-001')).toHaveLength(1);
    const backlinks = JSON.parse(fs.readFileSync(path.join(output, 'backlinks.json'), 'utf8'));
    expect(backlinks['DEF-GOV-001'].filter((link: { from: string }) => link.from === 'TASK-GOV-001')).toHaveLength(1);
    const page = fs.readFileSync(path.join(output, '00-gov.html'), 'utf8');
    expect(page.match(/href="00-gov\.html#DEF-GOV-001"/g)).toHaveLength(2);
  });

  it('links to the document itself when its metadata UID has no DOM anchor', () => {
    edit('00-gov.html', '</main>', '<a data-ref="DOC-REQ-001" data-relation="references">Requirements</a></main>');
    expect(build().valid).toBe(true);
    const page = fs.readFileSync(path.join(output, '00-gov.html'), 'utf8');
    expect(page).toContain('href="01-req.html">Requirements</a>');
  });

  it('keeps allowed preview navigation and refuses broken fragments in staged output', () => {
    const preview = '<!doctype html><html lang="vi"><head><meta charset="utf-8"><title>Preview</title></head>' +
      '<body><main><h1>Preview</h1><a href="00-gov.html#TASK-GOV-001">Task</a></main></body></html>';
    fs.writeFileSync(path.join(source, 'README.html'), preview);
    edit('00-gov.html', '</main>', '<a href="README.html">Home</a></main>');
    expect(build(['README.html']).valid).toBe(true);
    const manifest = fs.readFileSync(path.join(output, 'manifest.json'), 'utf8');
    edit('README.html', '#TASK-GOV-001', '#missing');
    expect(() => build(['README.html'])).toThrow('Broken offline link in README.html');
    expect(fs.readFileSync(path.join(output, 'manifest.json'), 'utf8')).toBe(manifest);
  });

  it('replaces images that are not published with their alt text instead of failing the build', () => {
    fs.mkdirSync(path.join(source, 'evidence'), { recursive: true });
    fs.writeFileSync(path.join(source, 'evidence', 'shot.png'), 'png');
    edit('00-gov.html', '</main>',
      '<img src="evidence/shot.png" alt="Screenshot of the review" style="width:100%"><img src="evidence/shot.png"></main>');
    expect(build().valid).toBe(true);
    const page = fs.readFileSync(path.join(output, '00-gov.html'), 'utf8');
    expect(page).not.toContain('<img');
    expect(page).toContain('<span>Screenshot of the review (chỉ có trong repo)</span>');
    expect(page).toContain('<span>evidence/shot.png (chỉ có trong repo)</span>');
  });
});
