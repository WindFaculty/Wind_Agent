import type { LifecycleStatus, RelationName } from './types.js';

export const GENERATOR_VERSION = '0.1.0';
export const SCHEMA_VERSION = '1.0.0';

export const UID_REGEX =
  /^(DOC|MOD|REQ|NFR|DES|API|EVT|ADR|RSR|SRC|POC|RISK|SEC|TC|EVD|DEF|UI|TASK)-[A-Z0-9]+-[0-9]{3,6}$/;

export const VALID_STATUSES: readonly LifecycleStatus[] = [
  'draft',
  'in-review',
  'approved',
  'superseded',
  'deprecated',
];

export interface RelationRule {
  inverse: string;
  acyclic: boolean;
  allowedFrom: readonly string[] | null;
  allowedTo: readonly string[] | null;
  sameKind?: boolean;
}

export const RELATION_RULES: Record<RelationName, RelationRule> = {
  contains: {
    inverse: 'contained-in',
    acyclic: true,
    allowedFrom: ['DOC'],
    allowedTo: null,
  },
  refines: {
    inverse: 'refined-by',
    acyclic: true,
    allowedFrom: ['REQ', 'NFR'],
    allowedTo: ['REQ', 'NFR'],
  },
  'allocated-to': {
    inverse: 'allocated-requirement',
    acyclic: false,
    allowedFrom: ['REQ', 'NFR'],
    allowedTo: ['MOD'],
  },
  'specified-by': {
    inverse: 'specifies',
    acyclic: false,
    allowedFrom: ['REQ', 'NFR'],
    allowedTo: ['DES', 'API', 'UI'],
  },
  'depends-on': {
    inverse: 'required-by',
    acyclic: true,
    allowedFrom: ['MOD', 'DES'],
    allowedTo: ['MOD', 'DES'],
  },
  emits: {
    inverse: 'emitted-by',
    acyclic: false,
    allowedFrom: ['MOD'],
    allowedTo: ['EVT'],
  },
  consumes: {
    inverse: 'consumed-by',
    acyclic: false,
    allowedFrom: ['MOD'],
    allowedTo: ['EVT'],
  },
  'verified-by': {
    inverse: 'verifies',
    acyclic: false,
    allowedFrom: ['REQ', 'NFR', 'SEC'],
    allowedTo: ['TC'],
  },
  'evidenced-by': {
    inverse: 'evidence-for',
    acyclic: false,
    allowedFrom: ['TC'],
    allowedTo: ['EVD'],
  },
  'implemented-by': {
    inverse: 'implements',
    acyclic: false,
    allowedFrom: ['REQ', 'DES'],
    allowedTo: null,
  },
  'justified-by': {
    inverse: 'justifies',
    acyclic: false,
    allowedFrom: ['ADR'],
    allowedTo: ['RSR', 'POC', 'SRC'],
  },
  'governed-by': {
    inverse: 'governs',
    acyclic: false,
    allowedFrom: ['MOD', 'DES'],
    allowedTo: ['ADR', 'SEC'],
  },
  'superseded-by': {
    inverse: 'supersedes',
    acyclic: true,
    allowedFrom: null,
    allowedTo: null,
    sameKind: true,
  },
  references: {
    inverse: 'referenced-by',
    acyclic: false,
    allowedFrom: null,
    allowedTo: null,
  },
};

export const FORBIDDEN_TAGS = new Set(['script', 'iframe', 'object', 'embed']);
export const RESOURCE_ATTR_TAGS = new Set(['img', 'link', 'script', 'iframe', 'source', 'video', 'audio', 'object', 'embed']);
export const FORBIDDEN_URL_SCHEMES = ['javascript:', 'vbscript:', 'data:text/html'];

export const SECRET_PATTERNS: readonly RegExp[] = [
  /\bBearer\s+[A-Za-z0-9._-]{24,}\b/,
  /-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----/,
  /\bAKIA[0-9A-Z]{16}\b/,
  /\b(?:ghp|gho|ghu|ghs|ghr|github_pat)_[A-Za-z0-9_]{20,}\b/,
];

export const DEFAULT_MAX_BYTES_PER_DOC = 2 * 1024 * 1024;
