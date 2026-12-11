import fs from 'node:fs';
import path from 'node:path';
import type { Root } from 'hast';
import { visit } from 'unist-util-visit';
import { isPathWithinRoot } from '../discover/index.js';
import { extractDocument } from '../extract/index.js';
import { parseHtmlFile, stringifyHast } from '../parse/index.js';

function localTarget(page: string, href: string): { file: string; fragment: string } | undefined {
  if (!href || /^[a-z][a-z\d+.-]*:/i.test(href) || href.startsWith('//')) return;
  const [pathname = '', fragment = ''] = href.split('#', 2);
  const decoded = decodeURIComponent(pathname.split('?')[0]!);
  return {
    file: decoded ? path.posix.normalize(path.posix.join(path.posix.dirname(page), decoded)) : page,
    fragment: decodeURIComponent(fragment),
  };
}

export function loadPreviewFile(root: string, file: string): Root | string {
  const abs = path.resolve(root, file);
  if (path.isAbsolute(file) || path.posix.normalize(file) !== file || file.includes('\\') ||
      !isPathWithinRoot(root, abs) || !isPathWithinRoot(root, fs.realpathSync(abs))) {
    throw new Error(`Invalid preview file path: ${file}`);
  }
  if (file.endsWith('.html')) {
    const parsed = parseHtmlFile(file, abs);
    const errors = [...parsed.parseDiagnostics, ...extractDocument(parsed).securityDiagnostics];
    if (errors.length) throw new Error(`Invalid preview page ${file}: ${errors[0]!.message}`);
    return parsed.tree;
  }
  if (!file.endsWith('.json') && !file.endsWith('.txt')) {
    throw new Error(`Unsupported preview file: ${file}`);
  }
  return fs.readFileSync(abs, 'utf8').replace(/\r\n/g, '\n');
}

export function renderOfflinePage(tree: Root, page: string, outputPaths: ReadonlySet<string>): string {
  visit(tree, 'element', (node) => {
    const src = node.properties.src;
    if (node.tagName === 'img' && typeof src === 'string') {
      const target = localTarget(page, src);
      if (target && !outputPaths.has(target.file)) {
        const alt = typeof node.properties.alt === 'string' && node.properties.alt.trim() ? node.properties.alt : src;
        node.tagName = 'span';
        node.properties = {};
        node.children = [{ type: 'text', value: `${alt} (chỉ có trong repo)` }];
      }
      return;
    }
    const href = node.properties.href;
    if (node.tagName !== 'a' || typeof href !== 'string' ||
        node.properties.dataRef !== undefined || node.properties['data-ref'] !== undefined) return;
    const target = localTarget(page, href);
    if (target && !outputPaths.has(target.file)) {
      node.tagName = 'span';
      delete node.properties.href;
      node.children.push({ type: 'text', value: ' (chỉ có trong repo)' });
    }
  });
  return stringifyHast(tree).replace(/^<!doctype html>/i, '<!DOCTYPE html>') + '\n';
}

export function checkOfflineOutput(staging: string, files: readonly string[]): void {
  const published = new Set(files);
  const pages = new Map<string, { ids: Set<string>; links: string[] }>();
  for (const file of files.filter((item) => item.endsWith('.html'))) {
    const { tree } = parseHtmlFile(file, path.join(staging, file));
    const ids = new Set<string>();
    const links: string[] = [];
    visit(tree, 'element', (node) => {
      if (typeof node.properties.id === 'string') ids.add(node.properties.id);
      for (const attr of ['href', 'src']) {
        const link = node.properties[attr];
        if (typeof link === 'string') links.push(link);
      }
    });
    pages.set(file, { ids, links });
  }

  for (const [page, { links }] of pages) {
    for (const link of links) {
      const target = localTarget(page, link);
      if (!target) continue;
      const targetPage = pages.get(target.file);
      if (!published.has(target.file) || (target.fragment && targetPage && !targetPage.ids.has(target.fragment))) {
        throw new Error(`Broken offline link in ${page}: ${link}`);
      }
    }
  }
}
