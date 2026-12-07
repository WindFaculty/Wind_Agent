import crypto from 'node:crypto';
import fs from 'node:fs';
import type { Root } from 'hast';
import rehypeParse from 'rehype-parse';
import rehypeStringify from 'rehype-stringify';
import { unified } from 'unified';
import { DEFAULT_MAX_BYTES_PER_DOC } from '../constants.js';
import type { Diagnostic, ParsedDocument } from '../types.js';

const stringifier = unified().use(rehypeStringify);

export function normalizeLineEndings(text: string): string {
  return text.replace(/\r\n/g, '\n');
}

export function sha256Hex(content: string | Buffer): string {
  return crypto.createHash('sha256').update(content).digest('hex');
}

export function parseHtmlFile(
  relPath: string,
  absPath: string,
  maxBytes = DEFAULT_MAX_BYTES_PER_DOC,
): ParsedDocument {
  const diagnostics: Diagnostic[] = [];
  const stat = fs.statSync(absPath);
  if (stat.size > maxBytes) {
    diagnostics.push({
      code: 'WD_FILE_TOO_LARGE',
      severity: 'error',
      gate: 'Q01',
      message: `HTML file exceeds maxBytesPerDoc (${stat.size} > ${maxBytes})`,
      file: relPath,
    });
  }

  const rawText = fs.readFileSync(absPath, 'utf8');
  const normalizedText = normalizeLineEndings(rawText);
  const hash = sha256Hex(normalizedText);

  let capturedTree: Root | undefined;
  const vfile = unified()
    .use(rehypeParse, { emitParseErrors: true })
    .use(() => (tree: Root) => {
      capturedTree = tree;
    })
    .use(function captureOnlyCompiler() {
      this.compiler = () => '';
    })
    .processSync({ path: relPath, value: normalizedText });

  const tree: Root = capturedTree ?? { type: 'root', children: [] };

  for (const msg of vfile.messages) {
    const placeStart = msg.place && 'start' in msg.place ? msg.place.start : undefined;
    const line = msg.line ?? placeStart?.line;
    const column = msg.column ?? placeStart?.column;
    diagnostics.push({
      code: `WD_HTML_PARSE_${(msg.ruleId ?? 'ERROR').toUpperCase().replace(/[^A-Z0-9_]/g, '_')}`,
      severity: 'error',
      gate: 'Q01',
      message: `HTML syntax error (${msg.ruleId ?? 'parse5'}): ${msg.reason}`,
      file: relPath,
      ...(line !== undefined ? { line } : {}),
      ...(column !== undefined ? { column } : {}),
    });
  }

  return {
    relPath,
    absPath,
    rawText,
    normalizedText,
    hash,
    tree,
    parseDiagnostics: diagnostics,
  };
}

export function stringifyHast(tree: Root): string {
  return String(stringifier.stringify(tree));
}
