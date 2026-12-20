import fs from 'node:fs';
import path from 'node:path';
import type { Diagnostic, WindDocConfig } from '../types.js';

export interface DiscoveredFile {
  relPath: string;
  absPath: string;
}

export interface DiscoverResult {
  rootRealPath: string;
  files: DiscoveredFile[];
  diagnostics: Diagnostic[];
}

export function toPosixPath(p: string): string {
  return p.split(path.sep).join('/');
}

function globToRegExp(glob: string): RegExp {
  const normalized = glob.replace(/\\/g, '/').replace(/^\.\//, '');
  let regex = '^';
  let i = 0;
  while (i < normalized.length) {
    const ch = normalized[i]!;
    if (ch === '*') {
      if (normalized[i + 1] === '*') {
        if (normalized[i + 2] === '/') {
          regex += '(?:.*/)?';
          i += 3;
          continue;
        }
        regex += '.*';
        i += 2;
        continue;
      }
      regex += '[^/]*';
      i += 1;
      continue;
    }
    if (ch === '?') {
      regex += '[^/]';
      i += 1;
      continue;
    }
    if ('\\^$.|+()[]{}'.includes(ch)) {
      regex += '\\' + ch;
    } else {
      regex += ch;
    }
    i += 1;
  }
  regex += '$';
  return new RegExp(regex);
}

export function isPathWithinRoot(rootReal: string, candidateReal: string): boolean {
  const rel = path.relative(rootReal, candidateReal);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

/**
 * Literal directory prefix an include glob can match under, or null when the
 * glob only matches files at the root. A directory outside every prefix cannot
 * contain an included file, so the walker prunes it.
 */
function includeDirPrefix(glob: string): string | null {
  const normalized = glob.replace(/\\/g, '/').replace(/^\.\//, '');
  if (!normalized.includes('/')) return null;
  const firstWild = normalized.search(/[*?]/);
  const literal = firstWild === -1 ? normalized : normalized.slice(0, firstWild);
  const slash = literal.lastIndexOf('/');
  return slash === -1 ? '' : literal.slice(0, slash + 1);
}

export function discoverHtmlFiles(config: WindDocConfig, configDir: string): DiscoverResult {
  const diagnostics: Diagnostic[] = [];
  const resolvedRoot = path.resolve(configDir, config.rootDir);
  if (!fs.existsSync(resolvedRoot)) {
    diagnostics.push({
      code: 'WD_ROOT_MISSING',
      severity: 'error',
      gate: 'Q01',
      message: `Root directory does not exist: ${resolvedRoot}`,
      file: config.rootDir,
    });
    return { rootRealPath: resolvedRoot, files: [], diagnostics };
  }

  const rootRealPath = fs.realpathSync(resolvedRoot);
  const includeRegexes = config.include.map(globToRegExp);
  const includePrefixes = config.include.map(includeDirPrefix);
  const excludeRegexes = config.exclude.map(globToRegExp);

  const collected: DiscoveredFile[] = [];
  const visitedDirs = new Set<string>();
  const lowerSeen = new Map<string, string>();

  const couldContainInclude = (relDirPosix: string): boolean => {
    const rel = relDirPosix + '/';
    return includePrefixes.some(
      (prefix) => prefix !== null && (prefix === '' || rel.startsWith(prefix) || prefix.startsWith(rel)),
    );
  };

  function walk(currentDir: string): void {
    let realDir: string;
    try {
      realDir = fs.realpathSync(currentDir);
    } catch (err) {
      diagnostics.push({
        code: 'WD_PATH_RESOLVE_ERROR',
        severity: 'error',
        gate: 'Q01',
        message: `Cannot resolve path ${currentDir}: ${err instanceof Error ? err.message : String(err)}`,
        file: toPosixPath(path.relative(rootRealPath, currentDir) || '.'),
      });
      return;
    }

    if (!isPathWithinRoot(rootRealPath, realDir)) {
      diagnostics.push({
        code: 'WD_PATH_TRAVERSAL',
        severity: 'error',
        gate: 'Q01',
        message: `Directory escapes workspace root via symlink or traversal: ${currentDir}`,
        file: toPosixPath(currentDir),
      });
      return;
    }

    if (visitedDirs.has(realDir)) return;
    visitedDirs.add(realDir);

    const entries = fs.readdirSync(currentDir, { withFileTypes: true });
    entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

    for (const entry of entries) {
      const fullPath = path.join(currentDir, entry.name);
      const relRaw = path.relative(rootRealPath, fullPath);
      const relPosix = toPosixPath(relRaw);

      if (excludeRegexes.some((rx) => rx.test(relPosix) || rx.test(relPosix + '/'))) {
        continue;
      }

      if (entry.isSymbolicLink()) {
        let targetReal: string;
        try {
          targetReal = fs.realpathSync(fullPath);
        } catch {
          diagnostics.push({
            code: 'WD_BROKEN_SYMLINK',
            severity: 'error',
            gate: 'Q01',
            message: `Broken or unreadable symlink: ${relPosix}`,
            file: relPosix,
          });
          continue;
        }
        if (!isPathWithinRoot(rootRealPath, targetReal)) {
          diagnostics.push({
            code: 'WD_SYMLINK_ESCAPE',
            severity: 'error',
            gate: 'Q01',
            message: `Symlink escapes workspace root: ${relPosix} -> ${targetReal}`,
            file: relPosix,
          });
          continue;
        }
        const stat = fs.statSync(targetReal);
        if (stat.isDirectory()) {
          if (couldContainInclude(relPosix)) walk(fullPath);
        } else if (stat.isFile() && relPosix.endsWith('.html')) {
          if (includeRegexes.some((rx) => rx.test(relPosix))) {
            collected.push({ relPath: relPosix, absPath: targetReal });
          }
        }
        continue;
      }

      if (entry.isDirectory()) {
        if (entry.name === 'node_modules' || entry.name === '.git') continue;
        if (couldContainInclude(relPosix)) walk(fullPath);
      } else if (entry.isFile() && entry.name.endsWith('.html')) {
        if (!includeRegexes.some((rx) => rx.test(relPosix))) continue;
        const realFile = fs.realpathSync(fullPath);
        if (!isPathWithinRoot(rootRealPath, realFile)) {
          diagnostics.push({
            code: 'WD_PATH_TRAVERSAL',
            severity: 'error',
            gate: 'Q01',
            message: `File resolves outside workspace root: ${relPosix}`,
            file: relPosix,
          });
          continue;
        }
        const lower = relPosix.toLowerCase();
        const prev = lowerSeen.get(lower);
        if (prev && prev !== relPosix) {
          diagnostics.push({
            code: 'WD_CASE_COLLISION',
            severity: 'error',
            gate: 'Q04',
            message: `Case-insensitive path collision between ${prev} and ${relPosix}`,
            file: relPosix,
          });
        } else {
          lowerSeen.set(lower, relPosix);
        }
        collected.push({ relPath: relPosix, absPath: realFile });
      }
    }
  }

  walk(rootRealPath);
  collected.sort((a, b) => (a.relPath < b.relPath ? -1 : a.relPath > b.relPath ? 1 : 0));

  return { rootRealPath, files: collected, diagnostics };
}
