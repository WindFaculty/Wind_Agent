import { execFileSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { DEFAULT_MAX_BYTES_PER_DOC, GENERATOR_VERSION, SCHEMA_VERSION } from './constants.js';
import { discoverHtmlFiles, type DiscoveredFile } from './discover/index.js';
import { extractDocument } from './extract/index.js';
import { parseHtmlFile } from './parse/index.js';
import { buildRegistry, validateConfigSchema } from './registry/index.js';
import { loadProjectModel, RefIndex } from './model/index.js';
import { emitDeterministicBuild } from './render/index.js';
import { resolveProject } from './resolve/index.js';
import { buildTraceReport } from './trace/index.js';
import type {
  BacklinkEntry,
  BuildResult,
  Diagnostic,
  Snapshot,
  ValidateResult,
  WindDocConfig,
} from './types.js';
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

export interface ResolvedQuery {
  rootRealPath: string;
  snapshot: Snapshot;
  backlinks: Record<string, BacklinkEntry[]>;
  diagnostics: Diagnostic[];
}

interface QueryCacheFile {
  fingerprint: string;
  snapshot: Snapshot;
  backlinks: Record<string, BacklinkEntry[]>;
}

// Keyed on file metadata, not content: editing a file updates mtime. Upgrade to
// content hashes if a stale snapshot is ever observed.
function queryCacheFingerprint(
  config: WindDocConfig,
  files: DiscoveredFile[],
  sourceRevision: string,
): string {
  const hash = crypto.createHash('sha256');
  hash.update(`${GENERATOR_VERSION}\0${SCHEMA_VERSION}\0${sourceRevision}\0${JSON.stringify(config)}`);
  for (const file of files) {
    const stat = fs.statSync(file.absPath);
    hash.update(`\0${file.relPath}\0${stat.size}\0${stat.mtimeMs}`);
  }
  return hash.digest('hex');
}

/**
 * Resolve the project for read-only queries (get/impact/context) without the
 * integrity validation and trace report those commands never use. Optionally
 * reuses a cached snapshot when no source file changed.
 */
export function loadQueryProject(
  config: WindDocConfig,
  configDir: string,
  options: { cache?: boolean; sourceRevision?: string } = {},
): ResolvedQuery {
  const discovery = discoverHtmlFiles(config, configDir);
  const diagnostics: Diagnostic[] = [...discovery.diagnostics];
  // Query output never shows the revision, and a commit alone should not
  // invalidate the cache when no file changed: file metadata is the truth here.
  const sourceRevision = options.sourceRevision ?? 'worktree';

  const cacheFile = path.join(discovery.rootRealPath, '.winddoc', 'cache', 'query-ir.json');
  let fingerprint: string | null = null;
  if (options.cache) {
    try {
      fingerprint = queryCacheFingerprint(config, discovery.files, sourceRevision);
      const cached = JSON.parse(fs.readFileSync(cacheFile, 'utf8')) as QueryCacheFile;
      if (cached.fingerprint === fingerprint) {
        return {
          rootRealPath: discovery.rootRealPath,
          snapshot: cached.snapshot,
          backlinks: cached.backlinks,
          diagnostics,
        };
      }
    } catch {
      // Cache is an optimization only: read/parse/stat failures fall through.
    }
  }

  const parsedDocs = discovery.files.map((f) =>
    parseHtmlFile(f.relPath, f.absPath, config.maxBytesPerDoc ?? DEFAULT_MAX_BYTES_PER_DOC),
  );
  const extractedDocs = parsedDocs.map(extractDocument);
  const registry = buildRegistry(extractedDocs);
  diagnostics.push(...registry.diagnostics);
  const resolved = resolveProject(config, extractedDocs, registry, sourceRevision);

  if (options.cache && fingerprint) {
    try {
      fs.mkdirSync(path.dirname(cacheFile), { recursive: true });
      const tmpFile = `${cacheFile}.tmp`;
      const payload: QueryCacheFile = {
        fingerprint,
        snapshot: resolved.snapshot,
        backlinks: resolved.backlinks,
      };
      fs.writeFileSync(tmpFile, JSON.stringify(payload), 'utf8');
      fs.renameSync(tmpFile, cacheFile);
    } catch {
      // Cache writes are best-effort; a read-only checkout must still work.
    }
  }

  return {
    rootRealPath: discovery.rootRealPath,
    snapshot: resolved.snapshot,
    backlinks: resolved.backlinks,
    diagnostics,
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
