import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { HtmlValidate } from 'html-validate';
import { describe, expect, it, vi } from 'vitest';
import { buildProject, loadConfig } from '@winddoc/core';

const validConfigPath = path.resolve(import.meta.dirname, '../../fixtures/valid/winddoc.config.json');

describe('Build determinism, last-good preservation, and html-validate compliance', () => {
  it('produces identical buildHash across two clean builds and passes html-validate on emitted HTML', async () => {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-build-'));
    const out1 = path.join(tmpRoot, 'out1');
    const out2 = path.join(tmpRoot, 'out2');

    try {
      const loaded = loadConfig(validConfigPath);
      const b1 = buildProject(loaded.config, loaded.configDir, {
        clean: true,
        outDir: out1,
        sourceRevision: 'det-rev',
      });
      const b2 = buildProject(loaded.config, loaded.configDir, {
        clean: true,
        outDir: out2,
        sourceRevision: 'det-rev',
      });

      expect(b1.valid).toBe(true);
      expect(b2.valid).toBe(true);
      expect(b1.manifest).not.toBeNull();
      expect(b2.manifest).not.toBeNull();
      expect(b1.manifest!.buildHash).toBe(b2.manifest!.buildHash);
      expect(b1.manifest!.files).toEqual(b2.manifest!.files);

      // Verify compiled HTML resolves hrefs (no missing href on data-ref)
      const compiledReq = fs.readFileSync(path.join(out1, '01-req.html'), 'utf8');
      expect(compiledReq).toContain('href="03-des.html#DES-AGT-001"');

      // Run html-validate on emitted portal + compiled docs
      const htmlvalidate = new HtmlValidate({
        extends: ['html-validate:recommended'],
        rules: {
          'no-trailing-whitespace': 'off',
        },
      });
      for (const rel of ['index.html', 'registry.html', 'trace.html', 'quality.html', '01-req.html', '02-mod.html']) {
        const content = fs.readFileSync(path.join(out1, rel), 'utf8');
        const report = await htmlvalidate.validateString(content);
        expect(report.valid, `${rel}: ${JSON.stringify(report.results)}`).toBe(true);
      }
    } finally {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  it('preserves existing last-good dist output when a subsequent build fails validation', () => {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-lastgood-'));
    const srcDir = path.join(tmpRoot, 'docs');
    const outDir = path.join(tmpRoot, 'dist');
    fs.mkdirSync(srcDir, { recursive: true });
    fs.copyFileSync(
      path.resolve(import.meta.dirname, '../../fixtures/valid/00-gov.html'),
      path.join(srcDir, '00-gov.html'),
    );
    fs.copyFileSync(
      path.resolve(import.meta.dirname, '../../fixtures/valid/05-test.html'),
      path.join(srcDir, '05-test.html'),
    );

    try {
      const cfg = {
        schemaVersion: '1.0.0',
        rootDir: srcDir,
        include: ['*.html'],
        exclude: [],
        outDir,
      };
      const okBuild = buildProject(cfg, tmpRoot, { clean: true, sourceRevision: 'rev1' });
      expect(okBuild.valid).toBe(true);
      const goodManifest = fs.readFileSync(path.join(outDir, 'manifest.json'), 'utf8');

      // Inject invalid doc
      fs.writeFileSync(
        path.join(srcDir, 'bad.html'),
        '<!doctype html><html lang="vi"><head><meta charset="utf-8"><title>Bad</title></head><body><script>1</script></body></html>',
        'utf8',
      );
      const badBuild = buildProject(cfg, tmpRoot, { clean: false, sourceRevision: 'rev2' });
      expect(badBuild.valid).toBe(false);
      expect(badBuild.exitCode).toBe(1);
      expect(badBuild.preservedLastGood).toBe(true);
      expect(fs.readFileSync(path.join(outDir, 'manifest.json'), 'utf8')).toBe(goodManifest);
    } finally {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  it('restores the previous output if the staged directory cannot be published', () => {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'winddoc-publish-'));
    const outDir = path.join(tmpRoot, 'dist');
    const { config, configDir } = loadConfig(validConfigPath);
    try {
      const initial = buildProject(config, configDir, { outDir, sourceRevision: 'first' });
      expect(initial.valid).toBe(true);
      const oldManifest = fs.readFileSync(path.join(outDir, 'manifest.json'), 'utf8');
      const rename = fs.renameSync;
      const failure = vi.spyOn(fs, 'renameSync').mockImplementation((source, target) => {
        if (path.basename(String(source)).startsWith('.winddoc-stage-')) {
          throw new Error('Simulated directory publication failure');
        }
        rename(source, target);
      });
      try {
        expect(() => buildProject(config, configDir, { outDir, clean: true, sourceRevision: 'second' }))
          .toThrow('Simulated directory publication failure');
      } finally {
        failure.mockRestore();
      }
      expect(fs.readFileSync(path.join(outDir, 'manifest.json'), 'utf8')).toBe(oldManifest);
      expect(fs.readdirSync(tmpRoot)).toEqual(['dist']);

      const retry = buildProject(config, configDir, { outDir, sourceRevision: 'second' });
      expect(retry.preservedLastGood).toBe(true);
      expect(fs.readFileSync(path.join(tmpRoot, '.dist.last-good', 'manifest.json'), 'utf8')).toBe(oldManifest);
      expect(retry.manifest?.buildHash).not.toBe(initial.manifest?.buildHash);
    } finally {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });
});
