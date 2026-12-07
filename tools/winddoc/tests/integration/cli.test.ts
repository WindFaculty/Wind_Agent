import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { beforeAll, describe, expect, it } from 'vitest';

const workspaceDir = path.resolve(import.meta.dirname, '../..');
const cliEntry = path.join(workspaceDir, 'packages/cli/dist/index.js');
const validConfig = path.join(workspaceDir, 'fixtures/valid/winddoc.config.json');
const invalidConfigDir = path.join(workspaceDir, 'fixtures/invalid');

describe('WindDoc CLI subprocess contract', () => {
  beforeAll(() => {
    if (!fs.existsSync(cliEntry)) {
      execFileSync('npx', ['tsc', '-b', 'tsconfig.json'], { cwd: workspaceDir });
    }
  });

  it('returns clean JSON stdout and exit 0 for doctor, validate, get, impact, context, report', () => {
    const run = (args: string[]) =>
      spawnSync(process.execPath, [cliEntry, ...args], { cwd: workspaceDir, encoding: 'utf8' });

    const docRes = run(['doctor', '--config', validConfig, '--format', 'json']);
    expect(docRes.status).toBe(0);
    expect(JSON.parse(docRes.stdout).ok).toBe(true);

    const valRes = run(['validate', '--config', validConfig, '--format', 'json']);
    expect(valRes.status).toBe(0);
    const valJson = JSON.parse(valRes.stdout);
    expect(valJson.valid).toBe(true);
    expect(valJson.entities).toBe(24);

    const getRes = run(['get', 'REQ-AGT-002', '--config', validConfig, '--format', 'json']);
    expect(getRes.status).toBe(0);
    expect(JSON.parse(getRes.stdout).item.id).toBe('REQ-AGT-002');

    const impactRes = run(['impact', 'MOD-GW-001', '--depth', '2', '--config', validConfig, '--format', 'json']);
    expect(impactRes.status).toBe(0);
    expect(JSON.parse(impactRes.stdout).affected.length).toBeGreaterThan(0);

    const ctxRes = run([
      'context',
      'REQ-AGT-001',
      'REQ-AGT-002',
      '--approved-only',
      '--config',
      validConfig,
      '--format',
      'json',
    ]);
    expect(ctxRes.status).toBe(0);
    expect(JSON.parse(ctxRes.stdout).sections.map((s: { id: string }) => s.id)).toEqual(['REQ-AGT-001']);

    const repRes = run(['report', '--scope', 'D1', '--config', validConfig, '--format', 'json']);
    expect(repRes.status).toBe(0);
    expect(JSON.parse(repRes.stdout).traceSummary.totalRequirements).toBe(4);
  });

  it('returns exit 1 on validation/lookup errors and exit 2 on invalid CLI flags or loopback violation', () => {
    const run = (args: string[]) =>
      spawnSync(process.execPath, [cliEntry, ...args], { cwd: workspaceDir, encoding: 'utf8' });

    const missingId = run(['get', 'REQ-NOPE-999', '--config', validConfig, '--format', 'json']);
    expect(missingId.status).toBe(1);

    const badArg = run(['validate', '--unknown-flag']);
    expect(badArg.status).toBe(2);

    const nonLoopback = run(['serve', '--host', '0.0.0.0', '--config', validConfig]);
    expect(nonLoopback.status).toBe(2);

    const tmpCfg = path.join(os.tmpdir(), `winddoc-badcfg-${process.pid}.json`);
    fs.writeFileSync(
      tmpCfg,
      JSON.stringify({
        schemaVersion: '1.0.0',
        rootDir: invalidConfigDir,
        include: ['04-unresolved-ref.html'],
        exclude: [],
        outDir: path.join(os.tmpdir(), 'unused'),
      }),
      'utf8',
    );
    try {
      const invalidRes = run(['validate', '--config', tmpCfg, '--format', 'json']);
      expect(invalidRes.status).toBe(1);
      expect(JSON.parse(invalidRes.stdout).valid).toBe(false);
    } finally {
      fs.rmSync(tmpCfg, { force: true });
    }
  });
});
