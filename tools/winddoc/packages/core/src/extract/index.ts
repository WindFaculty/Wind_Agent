import type { Element, ElementContent, Root, Text } from 'hast';
import { visit } from 'unist-util-visit';
import {
  FORBIDDEN_TAGS,
  FORBIDDEN_URL_SCHEMES,
  RESOURCE_ATTR_TAGS,
  SECRET_PATTERNS,
  UID_REGEX,
  VALID_STATUSES,
} from '../constants.js';
import { sha256Hex } from '../parse/index.js';
import type {
  AuthoredRef,
  Diagnostic,
  DocumentRecord,
  EntityRecord,
  EvidenceRecord,
  ExtractedDocument,
  LifecycleStatus,
  ParsedDocument,
  RawHrefLink,
  SourceLocation,
} from '../types.js';

function getAttr(node: Element, name: string): string | null {
  const props = node.properties;
  if (!props) return null;
  const camel = name.replace(/-([a-z])/g, (_, c: string) => c.toUpperCase());
  const val = props[name] ?? props[camel];
  if (val === undefined || val === null || val === false) return null;
  if (Array.isArray(val)) return val.join(' ');
  if (val === true) return '';
  return String(val);
}

function getTextContent(node: Element | ElementContent): string {
  if (node.type === 'text') return (node as Text).value;
  if (node.type === 'element') {
    return (node as Element).children.map(getTextContent).join('');
  }
  return '';
}

function extractHeadingTitle(node: Element): string | null {
  let found: string | null = null;
  for (const child of node.children) {
    if (child.type === 'element' && /^h[1-6]$/.test(child.tagName)) {
      const txt = getTextContent(child).trim().replace(/\s+/g, ' ');
      if (txt) return txt;
    }
    if (child.type === 'element') {
      const nested = extractHeadingTitle(child);
      if (nested) {
        found = nested;
        break;
      }
    }
  }
  return found;
}

function nodeLocation(relPath: string, node: Element): SourceLocation {
  const start = node.position?.start;
  return {
    path: relPath,
    line: start?.line ?? 1,
    column: start?.column ?? 1,
  };
}

function isUnsafeUrl(raw: string): boolean {
  const cleaned = raw.replace(/[\u0000-\u0020]+/g, '').toLowerCase();
  return FORBIDDEN_URL_SCHEMES.some((scheme) => cleaned.startsWith(scheme));
}

function isExternalHttpUrl(raw: string): boolean {
  const trimmed = raw.trim().toLowerCase();
  return trimmed.startsWith('http://') || trimmed.startsWith('https://');
}

function isStatus(val: string | null): val is LifecycleStatus {
  return val !== null && (VALID_STATUSES as readonly string[]).includes(val);
}

export function extractDocument(parsed: ParsedDocument): ExtractedDocument {
  const { relPath, absPath, hash, tree, normalizedText } = parsed;
  const metaDiagnostics: Diagnostic[] = [];
  const securityDiagnostics: Diagnostic[] = [];

  // Secret scan on normalized source text
  const lines = normalizedText.split('\n');
  for (let idx = 0; idx < lines.length; idx++) {
    const lineText = lines[idx]!;
    for (const pattern of SECRET_PATTERNS) {
      if (pattern.test(lineText)) {
        securityDiagnostics.push({
          code: 'WD_SECRET_PATTERN',
          severity: 'error',
          gate: 'Q06',
          message: 'Potential secret or credential pattern detected in source HTML',
          file: relPath,
          line: idx + 1,
          column: 1,
          hint: 'Redact credentials before committing or building docs/context.',
        });
      }
    }
  }

  let metaId: string | null = null;
  let metaType: string | null = null;
  let metaStatus: string | null = null;
  let metaOwner: string | null = null;
  let metaRevision: string | null = null;
  let metaAliases: string[] = [];
  let docTitle = '';
  let language = 'vi';

  const domIds = new Set<string>();
  const entities: EntityRecord[] = [];
  const evidence: EvidenceRecord[] = [];
  const authoredRefs: AuthoredRef[] = [];
  const rawLinks: RawHrefLink[] = [];

  // Pre-scan html/head metadata
  visit(tree, 'element', (node: Element) => {
    if (node.tagName === 'html') {
      const lang = getAttr(node, 'lang');
      if (lang) language = lang.trim();
    } else if (node.tagName === 'title' && !docTitle) {
      docTitle = getTextContent(node).trim().replace(/\s+/g, ' ');
    } else if (node.tagName === 'meta') {
      const name = getAttr(node, 'name')?.trim().toLowerCase();
      const content = getAttr(node, 'content')?.trim() ?? null;
      if (name === 'winddoc:id') metaId = content;
      else if (name === 'winddoc:type') metaType = content;
      else if (name === 'winddoc:status') metaStatus = content;
      else if (name === 'winddoc:owner') metaOwner = content;
      else if (name === 'winddoc:revision') metaRevision = content;
      else if (name === 'winddoc:aliases' && content) {
        metaAliases = content.split(',').map((s) => s.trim()).filter(Boolean);
      } else if (name?.startsWith('winddoc:') && name !== 'winddoc:aliases') {
        metaDiagnostics.push({
          code: 'WD_UNKNOWN_METADATA',
          severity: 'error',
          gate: 'Q01',
          message: `Unknown WindDoc metadata "${name}"`,
          file: relPath,
          line: node.position?.start.line ?? 1,
          column: node.position?.start.column ?? 1,
        });
      }
    }
  });

  // Validate required document metadata
  if (!metaId) {
    metaDiagnostics.push({
      code: 'WD_META_MISSING_ID',
      severity: 'error',
      gate: 'Q01',
      message: 'Missing required <meta name="winddoc:id">',
      file: relPath,
      line: 1,
      column: 1,
    });
  } else if (!UID_REGEX.test(metaId)) {
    metaDiagnostics.push({
      code: 'WD_BAD_DOC_UID',
      severity: 'error',
      gate: 'Q01',
      message: `Document ID "${metaId}" does not match WindDoc UID format`,
      file: relPath,
      line: 1,
      column: 1,
    });
  }

  if (!metaType) {
    metaDiagnostics.push({
      code: 'WD_META_MISSING_TYPE',
      severity: 'error',
      gate: 'Q01',
      message: 'Missing required <meta name="winddoc:type">',
      file: relPath,
      line: 1,
      column: 1,
    });
  }

  if (!metaStatus) {
    metaDiagnostics.push({
      code: 'WD_META_MISSING_STATUS',
      severity: 'error',
      gate: 'Q01',
      message: 'Missing required <meta name="winddoc:status">',
      file: relPath,
      line: 1,
      column: 1,
    });
  } else if (!isStatus(metaStatus)) {
    metaDiagnostics.push({
      code: 'WD_META_INVALID_STATUS',
      severity: 'error',
      gate: 'Q01',
      message: `Invalid winddoc:status "${metaStatus}"`,
      file: relPath,
      line: 1,
      column: 1,
    });
  }

  if (!metaOwner) {
    metaDiagnostics.push({
      code: 'WD_META_MISSING_OWNER',
      severity: 'error',
      gate: 'Q01',
      message: 'Missing required <meta name="winddoc:owner">',
      file: relPath,
      line: 1,
      column: 1,
    });
  }

  const revNum = metaRevision ? Number(metaRevision) : NaN;
  if (!metaRevision || !Number.isInteger(revNum) || revNum < 1) {
    metaDiagnostics.push({
      code: 'WD_META_INVALID_REVISION',
      severity: 'error',
      gate: 'Q01',
      message: `Missing or invalid <meta name="winddoc:revision"> (${metaRevision ?? 'missing'})`,
      file: relPath,
      line: 1,
      column: 1,
    });
  }

  const documentRecord: DocumentRecord | null =
    metaId && metaType && isStatus(metaStatus) && metaOwner && Number.isInteger(revNum) && revNum >= 1
      ? {
          id: metaId,
          type: metaType,
          title: docTitle || metaId,
          status: metaStatus,
          owner: metaOwner,
          revision: revNum,
          language,
          path: relPath,
          hash,
          ...(metaAliases.length > 0 ? { aliases: metaAliases } : {}),
        }
      : null;

  // Walk AST with ancestor tracking for entity scopes and security checks
  function walk(node: Element | Root, entityScopeStack: string[]): void {
    if (node.type === 'element') {
      const loc = nodeLocation(relPath, node);
      const tag = node.tagName.toLowerCase();

      // Security: forbidden elements
      if (FORBIDDEN_TAGS.has(tag)) {
        securityDiagnostics.push({
          code: 'WD_FORBIDDEN_TAG',
          severity: 'error',
          gate: 'Q01',
          message: `Forbidden <${tag}> element in source HTML`,
          file: relPath,
          line: loc.line,
          column: loc.column,
        });
      }

      // Security: svg checks (forbidden foreignObject or nested script already caught, plus style external url)
      if (tag === 'foreignobject') {
        securityDiagnostics.push({
          code: 'WD_UNSAFE_SVG_ELEMENT',
          severity: 'error',
          gate: 'Q06',
          message: 'Forbidden <foreignObject> inside SVG',
          file: relPath,
          line: loc.line,
          column: loc.column,
        });
      }

      // Security: inline event attributes and URL attributes
      if (node.properties) {
        for (const [propKey, propVal] of Object.entries(node.properties)) {
          if (/^on[a-z]+$/i.test(propKey)) {
            securityDiagnostics.push({
              code: 'WD_INLINE_EVENT_HANDLER',
              severity: 'error',
              gate: 'Q01',
              message: `Forbidden inline event attribute "${propKey}" on <${tag}>`,
              file: relPath,
              line: loc.line,
              column: loc.column,
            });
          }

          if (propKey === 'href' || propKey === 'src' || propKey === 'xlinkHref' || propKey === 'data') {
            const rawVal = Array.isArray(propVal) ? propVal.join(' ') : String(propVal ?? '');
            if (isUnsafeUrl(rawVal)) {
              securityDiagnostics.push({
                code: 'WD_UNSAFE_URL_SCHEME',
                severity: 'error',
                gate: 'Q01',
                message: `Unsafe URL scheme in ${propKey}="${rawVal}"`,
                file: relPath,
                line: loc.line,
                column: loc.column,
              });
            } else if (RESOURCE_ATTR_TAGS.has(tag) && isExternalHttpUrl(rawVal)) {
              securityDiagnostics.push({
                code: 'WD_EXTERNAL_RESOURCE_FETCH',
                severity: 'error',
                gate: 'Q01',
                message: `Forbidden external resource fetch on <${tag} ${propKey}="${rawVal}">`,
                file: relPath,
                line: loc.line,
                column: loc.column,
              });
            }
          }
        }
      }

      const idAttr = getAttr(node, 'id')?.trim() ?? null;
      if (idAttr) domIds.add(idAttr);

      const dataType = getAttr(node, 'data-type')?.trim() ?? null;
      const dataStatus = getAttr(node, 'data-status')?.trim() ?? null;
      let nextScopeStack = entityScopeStack;

      const isRootDocContainer = Boolean(idAttr && metaId && idAttr === metaId && dataType === 'document');

      if (!isRootDocContainer && (dataType !== null || (idAttr !== null && /^(DOC|MOD|REQ|NFR|DES|API|EVT|ADR|RSR|SRC|POC|RISK|SEC|TC|EVD|DEF|UI|TASK)-/i.test(idAttr)))) {
        if (!idAttr) {
          metaDiagnostics.push({
            code: 'WD_ENTITY_MISSING_ID',
            severity: 'error',
            gate: 'Q01',
            message: `Element with data-type="${dataType}" is missing an id attribute`,
            file: relPath,
            line: loc.line,
            column: loc.column,
          });
        } else if (!UID_REGEX.test(idAttr)) {
          metaDiagnostics.push({
            code: 'WD_BAD_ENTITY_UID',
            severity: 'error',
            gate: 'Q01',
            message: `Entity ID "${idAttr}" does not match WindDoc UID format`,
            file: relPath,
            line: loc.line,
            column: loc.column,
          });
        } else {
          const effStatus: LifecycleStatus = isStatus(dataStatus)
            ? dataStatus
            : isStatus(metaStatus)
              ? metaStatus
              : 'draft';
          if (dataStatus && !isStatus(dataStatus)) {
            metaDiagnostics.push({
              code: 'WD_ENTITY_INVALID_STATUS',
              severity: 'error',
              gate: 'Q01',
              message: `Entity "${idAttr}" has invalid data-status="${dataStatus}"`,
              file: relPath,
              line: loc.line,
              column: loc.column,
            });
          }

          const entityText = getTextContent(node).trim().replace(/\s+/g, ' ');
          const aliasesAttr = getAttr(node, 'data-aliases');
          const aliases = aliasesAttr
            ? aliasesAttr.split(',').map((s) => s.trim()).filter(Boolean)
            : [];
          const entityTitle = extractHeadingTitle(node) ?? entityText.slice(0, 80) ?? idAttr;

          const record: EntityRecord = {
            id: idAttr,
            kind: dataType ?? idAttr.split('-')[0]!.toLowerCase(),
            documentId: metaId ?? 'UNKNOWN',
            title: entityTitle,
            status: effStatus,
            anchor: idAttr,
            source: loc,
            hash: sha256Hex(`${idAttr}|${dataType ?? ''}|${effStatus}|${entityText}`),
            ...(aliases.length > 0 ? { aliases } : {}),
            text: entityText,
          };
          entities.push(record);

          if (dataType === 'evidence' || idAttr.startsWith('EVD-')) {
            const testId = getAttr(node, 'data-test-id') ?? '';
            const codeCommit = getAttr(node, 'data-code-commit') ?? '';
            const docHashAttr = getAttr(node, 'data-doc-hash') ?? '';
            const runId = getAttr(node, 'data-run-id') ?? '';
            const resultAttr = getAttr(node, 'data-result') ?? 'fail';
            const result =
              resultAttr === 'pass' || resultAttr === 'fail' || resultAttr === 'skipped' || resultAttr === 'error'
                ? resultAttr
                : 'error';
            evidence.push({
              id: idAttr,
              testId,
              codeCommit,
              docHash: docHashAttr,
              runId,
              result,
              artifact: getAttr(node, 'data-artifact') ?? relPath,
            });
          }

          nextScopeStack = [...entityScopeStack, idAttr];
        }
      }

      if (tag === 'a') {
        const dataRef = getAttr(node, 'data-ref')?.trim() ?? null;
        const dataRelation = getAttr(node, 'data-relation')?.trim() ?? null;
        const href = getAttr(node, 'href')?.trim() ?? null;
        const fromId = nextScopeStack[nextScopeStack.length - 1] ?? metaId ?? 'UNKNOWN';

        if (dataRef !== null) {
          authoredRefs.push({
            fromId,
            targetRef: dataRef,
            relation: dataRelation ?? 'references',
            rawHref: href,
            source: loc,
            label: getTextContent(node).trim(),
          });
        }
        if (href !== null) {
          rawLinks.push({
            href,
            source: loc,
            isResource: false,
            tagName: tag,
          });
        }
      } else if (RESOURCE_ATTR_TAGS.has(tag)) {
        const resPath = getAttr(node, 'href') ?? getAttr(node, 'src');
        if (resPath !== null) {
          rawLinks.push({
            href: resPath.trim(),
            source: loc,
            isResource: true,
            tagName: tag,
          });
        }
      }

      for (const child of node.children) {
        if (child.type === 'element') walk(child, nextScopeStack);
      }
      return;
    }

    for (const child of node.children) {
      if (child.type === 'element') walk(child, entityScopeStack);
    }
  }

  walk(tree, []);

  return {
    relPath,
    absPath,
    hash,
    tree,
    meta: {
      id: metaId,
      type: metaType,
      status: metaStatus,
      owner: metaOwner,
      revision: metaRevision,
      aliases: metaAliases,
      title: docTitle || metaId || relPath,
      language,
    },
    documentRecord,
    entities,
    evidence,
    domIds,
    authoredRefs,
    rawLinks,
    securityDiagnostics,
    metaDiagnostics,
  };
}
