import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { DEFAULT_MAX_BYTES_PER_DOC, GENERATOR_VERSION, SCHEMA_VERSION } from './constants.js';
import { discoverHtmlFiles } from './discover/index.js';
import { extractDocument } from './extract/index.js';
import { parseHtmlFile } from './parse/index.js';
import { buildRegistry, validateConfigSchema } from './registry/index.js';
import { loadProjectModel, RefIndex } from './model/index.js';
import { emitDeterministicBuild } from './render/index.js';
import { resolveProject } from './resolve/index.js';
import { buildTraceReport } from './trace/index.js';
import type { BuildResult, Diagnostic, ValidateResult, WindDocConfig } from './types.js';
import { validateProjectIntegrity } from './validate/index.js';

export interface LoadedConfig {
  config: WindDocConfig;
  configPath: string;
  configDir: string;
}

export function loadConfig(configPath: string): LoadedConfig {
  const absConfig = path.resolve(configPath);
  if (!fs.existsSync(absConfig)) {
    throw new Error(`Config file not found: ${absConfig}`);
  }
  const raw = JSON.parse(fs.readFileSync(absConfig, 'utf8')) as unknown;
  const schemaErrors = validateConfigSchema(raw, path.basename(absConfig));
  if (schemaErrors.length > 0) {
    throw new Error(schemaErrors.map((e) => e.message).join('; '));
  }
  return {
    config: raw as WindDocConfig,
    configPath: absConfig,
    configDir: path.dirname(absConfig),
  };
}

function detectGitRevision(cwd: string): string {
  try {
    return execFileSync('git', ['rev-parse', '--short', 'HEAD'], {
      cwd,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim() || 'worktree';
  } catch {
    return 'worktree';
  }
}

export function runDoctor(configPath?: string): {
  ok: boolean;
  generatorVersion: string;
  schemaVersion: string;
  nodeVersion: string;
  platform: string;
  arch: string;
  configPath: string | null;
  configValid: boolean;
  errors: string[];
} {
  const errors: string[] = [];
  const major = Number(process.versions.node.split('.')[0]);
  if (major < 24) {
    errors.push(`Node >=24 required; detected ${process.version}`);
  }
  let resolvedConfigPath: string | null = null;
  let configValid = true;
  if (configPath) {
    try {
      const loaded = loadConfig(configPath);
      resolvedConfigPath = loaded.configPath;
      const rootAbs = path.resolve(loaded.configDir, loaded.config.rootDir);
      if (!fs.existsSync(rootAbs)) {
        configValid = false;
        errors.push(`Configured rootDir does not exist: ${rootAbs}`);
      }
    } catch (err) {
      configValid = false;
      errors.push(err instanceof Error ? err.message : String(err));
    }
  }
  return {
    ok: errors.length === 0,
    generatorVersion: GENERATOR_VERSION,
    schemaVersion: SCHEMA_VERSION,
    nodeVersion: process.version,
    platform: process.platform,
    arch: process.arch,
    configPath: resolvedConfigPath,
    configValid,
    errors,
  };
}

export function validateProject(
  config: WindDocConfig,
  configDir: string,
  options: { sourceRevision?: string } = {},
): ValidateResult {
  const discovery = discoverHtmlFiles(config, configDir);
  const parsedDocs = discovery.files.map((f) =>
    parseHtmlFile(f.relPath, f.absPath, config.maxBytesPerDoc ?? DEFAULT_MAX_BYTES_PER_DOC),
  );
  const extractedDocs = parsedDocs.map(extractDocument);
  const registry = buildRegistry(extractedDocs);

  const sourceRevision = options.sourceRevision ?? detectGitRevision(discovery.rootRealPath);
  const resolved = resolveProject(config, extractedDocs, registry, sourceRevision);

  const allDiagnostics: Diagnostic[] = validateProjectIntegrity(
    config,
    discovery.rootRealPath,
    parsedDocs,
    resolved,
    [...discovery.diagnostics, ...registry.diagnostics],
  );

  if (config.modelFile) {
    allDiagnostics.push(...loadProjectModel(config, configDir, new RefIndex(resolved.snapshot)).diagnostics);
  }

  const trace = buildTraceReport(resolved);
  const errorCount = allDiagnostics.filter((d) => d.severity === 'error').length;
  const warningCount = allDiagnostics.filter((d) => d.severity === 'warning').length;

  return {
    valid: errorCount === 0,
    exitCode: errorCount === 0 ? 0 : 1,
    diagnostics: allDiagnostics,
    errorCount,
    warningCount,
    resolved,
    trace,
  };
}

export function buildProject(
  config: WindDocConfig,
  configDir: string,
  options: { clean?: boolean; outDir?: string; sourceRevision?: string } = {},
): BuildResult {
  const outDirAbs = options.outDir
    ? path.resolve(options.outDir)
    : path.resolve(configDir, config.outDir);

  const val = validateProject(config, configDir, {
    ...(options.sourceRevision ? { sourceRevision: options.sourceRevision } : {}),
  });

  if (!val.valid) {
    return {
      valid: false,
      exitCode: 1,
      outDir: outDirAbs,
      diagnostics: val.diagnostics,
      manifest: null,
      preservedLastGood: fs.existsSync(outDirAbs),
    };
  }

  const rootRealPath = fs.realpathSync(path.resolve(configDir, config.rootDir));
  const { manifest, preservedLastGood } = emitDeterministicBuild({
    config,
    rootRealPath,
    outDirAbs,
    resolved: val.resolved,
    trace: val.trace,
    diagnostics: val.diagnostics,
    ...(options.clean !== undefined ? { clean: options.clean } : {}),
  });

  return {
    valid: true,
    exitCode: 0,
    outDir: outDirAbs,
    diagnostics: val.diagnostics,
    manifest,
    preservedLastGood,
  };
}
