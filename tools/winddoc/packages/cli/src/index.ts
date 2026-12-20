#!/usr/bin/env node
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import {
  analyzeImpact,
  buildContext,
  buildProject,
  exportLikeC4,
  getByUid,
  isPathWithinRoot,
  loadConfig,
  loadProjectModel,
  loadQueryProject,
  RefIndex,
  runDoctor,
  syncProject,
  validateProject,
} from '@winddoc/core';

type OutputFormat = 'text' | 'json';

interface ParsedArgs {
  command: string;
  positionals: string[];
  configPath: string;
  format: OutputFormat;
  clean: boolean;
  strictLifecycle: boolean;
  approvedOnly: boolean;
  check: boolean;
  outDir?: string;
  serveDir?: string;
  host: string;
  port: number;
  depth: number;
  limit: number;
  maxTokens: number;
  scope?: string;
}

class CliUsageError extends Error {}

function resolveDefaultConfigPath(): string {
  const local = path.resolve(process.cwd(), 'winddoc.config.json');
  if (fs.existsSync(local)) return local;
  const nested = path.resolve(process.cwd(), 'tools', 'winddoc', 'winddoc.config.json');
  if (fs.existsSync(nested)) return nested;
  return local;
}

function parseIntFlag(val: string | undefined, name: string): number {
  if (!val) throw new CliUsageError(`Missing value for ${name}`);
  const n = Number(val);
  if (!Number.isInteger(n) || n < 1) {
    throw new CliUsageError(`Invalid positive integer for ${name}: ${val}`);
  }
  return n;
}

function parseCliArgs(rawArgv: string[]): ParsedArgs {
  const argv = rawArgv[0] === '--' ? rawArgv.slice(1) : rawArgv;
  if (argv.length === 0) {
    throw new CliUsageError(
      'Usage: winddoc <doctor|validate|build|serve|sync|model|get|impact|context|report> [options]',
    );
  }

  const command = argv[0]!;
  const positionals: string[] = [];
  let configPath = resolveDefaultConfigPath();
  let format: OutputFormat = 'text';
  let clean = false;
  let strictLifecycle = false;
  let approvedOnly = false;
  let check = false;
  let outDir: string | undefined;
  let serveDir: string | undefined;
  let host = '127.0.0.1';
  let port = 4173;
  let depth = 2;
  let limit = 100;
  let maxTokens = 4000;
  let scope: string | undefined;

  for (let i = 1; i < argv.length; i++) {
    const arg = argv[i]!;
    if (arg === '--') continue;
    if (arg === '--format') {
      const next = argv[++i];
      if (next !== 'json' && next !== 'text') {
        throw new CliUsageError(`Invalid --format "${next ?? ''}" (expected json or text)`);
      }
      format = next;
    } else if (arg === '--config') {
      const next = argv[++i];
      if (!next) throw new CliUsageError('Missing value for --config');
      configPath = path.resolve(next);
    } else if (arg === '--out') {
      const next = argv[++i];
      if (!next) throw new CliUsageError('Missing value for --out');
      outDir = path.resolve(next);
    } else if (arg === '--dir') {
      const next = argv[++i];
      if (!next) throw new CliUsageError('Missing value for --dir');
      serveDir = path.resolve(next);
    } else if (arg === '--host') {
      const next = argv[++i];
      if (!next) throw new CliUsageError('Missing value for --host');
      host = next;
    } else if (arg === '--port') {
      port = parseIntFlag(argv[++i], '--port');
    } else if (arg === '--depth') {
      depth = parseIntFlag(argv[++i], '--depth');
    } else if (arg === '--limit') {
      limit = parseIntFlag(argv[++i], '--limit');
    } else if (arg === '--max-tokens') {
      maxTokens = parseIntFlag(argv[++i], '--max-tokens');
    } else if (arg === '--scope') {
      const next = argv[++i];
      if (!next) throw new CliUsageError('Missing value for --scope');
      scope = next;
    } else if (arg === '--clean') {
      clean = true;
    } else if (arg === '--strict-lifecycle') {
      strictLifecycle = true;
    } else if (arg === '--approved-only') {
      approvedOnly = true;
    } else if (arg === '--check') {
      check = true;
    } else if (arg.startsWith('-')) {
      throw new CliUsageError(`Unknown flag: ${arg}`);
    } else {
      positionals.push(arg);
    }
  }

  return {
    command,
    positionals,
    configPath,
    format,
    clean,
    strictLifecycle,
    approvedOnly,
    check,
    ...(outDir ? { outDir } : {}),
    ...(serveDir ? { serveDir } : {}),
    host,
    port,
    depth,
    limit,
    maxTokens,
    ...(scope ? { scope } : {}),
  };
}

function writeOut(format: OutputFormat, payload: unknown, textLines: string[]): void {
  if (format === 'json') {
    process.stdout.write(JSON.stringify(payload, null, 2) + '\n');
  } else {
    process.stdout.write(textLines.join('\n') + '\n');
  }
}

const MIME_TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.txt': 'text/plain; charset=utf-8',
};

function startLoopbackServer(dirAbs: string, host: string, port: number): Promise<void> {
  if (host !== '127.0.0.1' && host !== 'localhost' && host !== '::1') {
    throw new CliUsageError(`Refusing non-loopback --host "${host}". Use 127.0.0.1 or localhost.`);
  }
  if (!fs.existsSync(dirAbs)) {
    throw new Error(`Serve directory does not exist: ${dirAbs}. Run "winddoc build" first.`);
  }
  const rootReal = fs.realpathSync(dirAbs);

  return new Promise((resolvePromise, rejectPromise) => {
    const server = http.createServer((req, res) => {
      if (req.method !== 'GET' && req.method !== 'HEAD') {
        res.writeHead(405, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Method Not Allowed');
        return;
      }

      const rawUrl = (req.url ?? '/').split('?')[0] ?? '/';
      let decoded: string;
      try {
        decoded = decodeURIComponent(rawUrl);
      } catch {
        res.writeHead(400);
        res.end('Bad Request');
        return;
      }

      const relPath = decoded === '/' ? 'index.html' : decoded.replace(/^\/+/, '');
      const candidate = path.resolve(rootReal, relPath);
      if (!isPathWithinRoot(rootReal, candidate)) {
        res.writeHead(403);
        res.end('Forbidden');
        return;
      }

      if (!fs.existsSync(candidate)) {
        res.writeHead(404);
        res.end('Not Found');
        return;
      }

      const realTarget = fs.realpathSync(candidate);
      if (!isPathWithinRoot(rootReal, realTarget)) {
        res.writeHead(403);
        res.end('Forbidden');
        return;
      }

      const finalFile = fs.statSync(realTarget).isDirectory()
        ? path.join(realTarget, 'index.html')
        : realTarget;
      if (!fs.existsSync(finalFile) || !isPathWithinRoot(rootReal, fs.realpathSync(finalFile))) {
        res.writeHead(404);
        res.end('Not Found');
        return;
      }

      const ext = path.extname(finalFile).toLowerCase();
      res.writeHead(200, {
        'Content-Type': MIME_TYPES[ext] ?? 'application/octet-stream',
        'X-Content-Type-Options': 'nosniff',
      });
      if (req.method === 'HEAD') {
        res.end();
      } else {
        fs.createReadStream(finalFile).pipe(res);
      }
    });

    server.on('error', rejectPromise);
    server.listen(port, host, () => {
      process.stderr.write(`WindDoc serving ${rootReal} at http://${host}:${port}/\n`);
    });
    process.on('SIGINT', () => {
      server.close(() => resolvePromise());
    });
  });
}

async function main(): Promise<number> {
  const args = parseCliArgs(process.argv.slice(2));

  if (args.command === 'doctor') {
    const res = runDoctor(fs.existsSync(args.configPath) ? args.configPath : undefined);
    writeOut(args.format, res, [
      `WindDoc Doctor: ${res.ok ? 'OK' : 'ERROR'}`,
      `  Node: ${res.nodeVersion} (${res.platform}/${res.arch})`,
      `  Generator: ${res.generatorVersion} (schema ${res.schemaVersion})`,
      `  Config: ${res.configPath ?? 'none'} (valid=${res.configValid})`,
      ...res.errors.map((e) => `  Error: ${e}`),
    ]);
    return res.ok ? 0 : 2;
  }

  let loaded;
  try {
    loaded = loadConfig(args.configPath);
  } catch (err) {
    throw new CliUsageError(err instanceof Error ? err.message : String(err));
  }

  const effectiveConfig = args.strictLifecycle
    ? { ...loaded.config, strictLifecycle: true }
    : loaded.config;

  if (args.command === 'validate') {
    const val = validateProject(effectiveConfig, loaded.configDir);
    const payload = {
      valid: val.valid,
      exitCode: val.exitCode,
      errorCount: val.errorCount,
      warningCount: val.warningCount,
      documents: val.resolved.snapshot.documents.length,
      entities: val.resolved.snapshot.entities.length,
      edges: val.resolved.snapshot.edges.length,
      diagnostics: val.diagnostics,
    };
    writeOut(args.format, payload, [
      `Validate: ${val.valid ? 'PASS' : 'FAIL'} (${val.errorCount} errors, ${val.warningCount} warnings)`,
      `  Documents: ${payload.documents}, Entities: ${payload.entities}, Edges: ${payload.edges}`,
      ...val.diagnostics.map(
        (d) => `  [${d.severity.toUpperCase()}][${d.gate}][${d.code}] ${d.file}${d.line ? `:${d.line}` : ''} - ${d.message}`,
      ),
    ]);
    return val.exitCode;
  }

  if (args.command === 'build') {
    const res = buildProject(effectiveConfig, loaded.configDir, {
      clean: args.clean,
      ...(args.outDir ? { outDir: args.outDir } : {}),
    });
    const payload = {
      valid: res.valid,
      exitCode: res.exitCode,
      outDir: res.outDir,
      preservedLastGood: res.preservedLastGood,
      manifest: res.manifest,
      diagnostics: res.diagnostics,
    };
    writeOut(args.format, payload, [
      `Build: ${res.valid ? 'PASS' : 'FAIL'} -> ${res.outDir}`,
      ...(res.manifest
        ? [
            `  buildHash: ${res.manifest.buildHash}`,
            `  files: ${res.manifest.files.length}, docs: ${res.manifest.inputDocCount}, entities: ${res.manifest.entityCount}`,
          ]
        : ['  Build aborted due to validation errors; output directory untouched.']),
    ]);
    return res.exitCode;
  }

  if (args.command === 'sync') {
    const res = syncProject(effectiveConfig, loaded.configDir, { check: args.check });
    writeOut(args.format, res, [
      `Sync${res.check ? ' --check' : ''}: ${res.ok ? 'PASS' : 'FAIL'} · ${res.files.length} trang · ${res.changedFiles.length} ${res.check ? 'lệch' : 'đã cập nhật'}`,
      ...res.changedFiles.map((f) => `  ${res.check ? 'stale' : 'updated'}: ${f}`),
      ...res.diagnostics.map((d) => `  [${d.severity}] ${d.code} ${d.file}: ${d.message}`),
    ]);
    return res.exitCode;
  }

  if (args.command === 'model') {
    if (args.positionals[0] !== 'export') throw new CliUsageError('Usage: winddoc model export [--out <file.c4>]');
    const val = validateProject(effectiveConfig, loaded.configDir);
    const refs = new RefIndex(val.resolved.snapshot);
    const res = loadProjectModel(effectiveConfig, loaded.configDir, refs);
    if (!res.model) {
      writeOut(args.format, { ok: false, diagnostics: res.diagnostics }, [
        effectiveConfig.modelFile ? 'Model export: FAIL' : 'Model export: FAIL · config không khai báo modelFile',
        ...res.diagnostics.map((d) => `  [${d.severity}] ${d.code} ${d.file}: ${d.message}`),
      ]);
      return 1;
    }
    const rootAbs = path.resolve(loaded.configDir, effectiveConfig.rootDir);
    const outAbs = path.resolve(args.outDir ?? path.join(rootAbs, '.winddoc', 'likec4', 'windagent.c4'));
    const linkBase = path.relative(rootAbs, path.dirname(outAbs)).split(path.sep).join('/') || '.';
    fs.mkdirSync(path.dirname(outAbs), { recursive: true });
    fs.writeFileSync(outAbs, exportLikeC4(res.model, refs, linkBase), 'utf8');
    const errors = res.diagnostics.filter((d) => d.severity === 'error').length;
    writeOut(args.format, { ok: errors === 0, out: outAbs, diagnostics: res.diagnostics }, [
      `Model export: ${errors === 0 ? 'PASS' : 'FAIL'} · LikeC4 → ${outAbs}`,
      `  Xem tương tác: npx likec4 start "${path.dirname(outAbs)}"`,
      ...res.diagnostics.map((d) => `  [${d.severity}] ${d.code} ${d.file}: ${d.message}`),
    ]);
    return errors === 0 ? 0 : 1;
  }

  if (args.command === 'serve') {
    const targetDir = args.serveDir ?? path.resolve(loaded.configDir, effectiveConfig.outDir);
    await startLoopbackServer(targetDir, args.host, args.port);
    return 0;
  }

  if (args.command === 'get') {
    const targetId = args.positionals[0];
    if (!targetId) throw new CliUsageError('Usage: winddoc get <ID>');
    const query = loadQueryProject(effectiveConfig, loaded.configDir, { cache: true });
    const lookup = getByUid(query.snapshot, targetId);
    if (!lookup.found) {
      writeOut(args.format, lookup, [`Not found: ${targetId}`]);
      return 1;
    }
    const backlinks = query.backlinks[targetId] ?? [];
    writeOut(args.format, { ...lookup, backlinks }, [
      `${lookup.kind.toUpperCase()} ${lookup.item.id}: ${lookup.item.title}`,
      `  status: ${lookup.item.status}, backlinks: ${backlinks.length}`,
    ]);
    return 0;
  }

  if (args.command === 'impact') {
    const targetId = args.positionals[0];
    if (!targetId) throw new CliUsageError('Usage: winddoc impact <ID>');
    const query = loadQueryProject(effectiveConfig, loaded.configDir, { cache: true });
    const lookup = getByUid(query.snapshot, targetId);
    if (!lookup.found) {
      writeOut(args.format, { error: `Unknown ID: ${targetId}` }, [`Unknown ID: ${targetId}`]);
      return 1;
    }
    const impact = analyzeImpact(query.snapshot, [targetId], {
      depth: args.depth,
      limit: args.limit,
    });
    writeOut(args.format, impact, [
      `Impact for ${targetId} (depth<=${impact.depth}, limit=${impact.limit}, truncated=${impact.truncated}): ${impact.affected.length} node(s)`,
      ...impact.affected.map((n) => `  [d=${n.depth}] ${n.id} (${n.kind}): ${n.path.join(' <- ')}`),
    ]);
    return 0;
  }

  if (args.command === 'context') {
    if (args.positionals.length === 0) {
      throw new CliUsageError('Usage: winddoc context <ID...>');
    }
    const query = loadQueryProject(effectiveConfig, loaded.configDir, { cache: true });
    const ctx = buildContext(query.snapshot, {
      ids: args.positionals,
      maxTokens: args.maxTokens,
      approvedOnly: args.approvedOnly,
    });
    writeOut(args.format, ctx, [
      `Context: ${ctx.sections.length} section(s), usedTokens=${ctx.usedTokens}/${ctx.maxTokens}, truncated=${ctx.truncated}`,
      ...ctx.sections.map((s) => `  ${s.id} [${s.status}, rev ${s.revision}] (${s.path}#${s.anchor})`),
    ]);
    return 0;
  }

  if (args.command === 'report') {
    const val = validateProject(effectiveConfig, loaded.configDir);
    const payload = {
      scope: args.scope ?? 'all',
      valid: val.valid,
      errorCount: val.errorCount,
      warningCount: val.warningCount,
      documents: val.resolved.snapshot.documents.length,
      entities: val.resolved.snapshot.entities.length,
      edges: val.resolved.snapshot.edges.length,
      traceSummary: val.trace.summary,
    };
    writeOut(args.format, payload, [
      `Report (scope=${payload.scope}): valid=${payload.valid}, docs=${payload.documents}, entities=${payload.entities}, edges=${payload.edges}`,
      `  Requirements: ${val.trace.summary.totalRequirements} total, ${val.trace.summary.plannedVerified} planned, ${val.trace.summary.executedPassed} pass`,
    ]);
    return val.exitCode;
  }

  throw new CliUsageError(`Unknown command "${args.command}"`);
}

main()
  .then((code) => {
    process.exitCode = code;
  })
  .catch((err) => {
    if (err instanceof CliUsageError) {
      process.stderr.write(`Error (usage/config): ${err.message}\n`);
      process.exitCode = 2;
    } else {
      process.stderr.write(`Internal error: ${err instanceof Error ? err.message : String(err)}\n`);
      process.exitCode = 3;
    }
  });
