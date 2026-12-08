import type { Root } from 'hast';

export type LifecycleStatus = 'draft' | 'in-review' | 'approved' | 'superseded' | 'deprecated';

export type RelationName =
  | 'contains'
  | 'refines'
  | 'allocated-to'
  | 'specified-by'
  | 'depends-on'
  | 'emits'
  | 'consumes'
  | 'verified-by'
  | 'evidenced-by'
  | 'implemented-by'
  | 'justified-by'
  | 'governed-by'
  | 'superseded-by'
  | 'references';

export type DiagnosticSeverity = 'error' | 'warning';
export type QualityGate = 'Q01' | 'Q02' | 'Q03' | 'Q04' | 'Q06';

export interface SourceLocation {
  path: string;
  line: number;
  column: number;
}

export interface Diagnostic {
  code: string;
  severity: DiagnosticSeverity;
  gate: QualityGate;
  message: string;
  file: string;
  line?: number;
  column?: number;
  hint?: string;
}

export interface DocumentRecord {
  id: string;
  type: string;
  title: string;
  status: LifecycleStatus;
  owner: string;
  revision: number;
  language: string;
  path: string;
  hash: string;
  aliases?: string[];
}

export interface EntityRecord {
  id: string;
  kind: string;
  documentId: string;
  title: string;
  status: LifecycleStatus;
  anchor: string;
  source: SourceLocation;
  hash: string;
  aliases?: string[];
  text?: string;
}

export interface EdgeRecord {
  from: string;
  to: string;
  relation: RelationName;
  source: SourceLocation;
  assertion: 'authored' | 'derived';
}

export interface EvidenceRecord {
  id: string;
  testId: string;
  codeCommit: string;
  docHash: string;
  runId: string;
  result: 'pass' | 'fail' | 'skipped' | 'error';
  artifact: string;
}

export interface Snapshot {
  schemaVersion: string;
  generatorVersion: string;
  sourceRevision: string;
  documents: DocumentRecord[];
  entities: EntityRecord[];
  edges: EdgeRecord[];
  evidence: EvidenceRecord[];
}

export interface WindDocConfig {
  schemaVersion: string;
  rootDir: string;
  include: string[];
  exclude: string[];
  outDir: string;
  strictLifecycle?: boolean;
  allowedTypes?: string[];
  maxBytesPerDoc?: number;
  previewFiles?: string[];
  /** Đường dẫn (tương đối rootDir) tới nav.json dùng cho `winddoc sync`. */
  navFile?: string;
  /** Đường dẫn (tương đối rootDir) tới mô hình kiến trúc dùng cho vùng `diagram:*` và `winddoc model export`. */
  modelFile?: string;
}

export interface AuthoredRef {
  fromId: string;
  targetRef: string;
  relation: string;
  rawHref: string | null;
  source: SourceLocation;
  label: string;
}

export interface RawHrefLink {
  href: string;
  source: SourceLocation;
  isResource: boolean;
  tagName: string;
}

export interface ParsedDocument {
  relPath: string;
  absPath: string;
  rawText: string;
  normalizedText: string;
  hash: string;
  tree: Root;
  parseDiagnostics: Diagnostic[];
}

export interface ExtractedDocument {
  relPath: string;
  absPath: string;
  hash: string;
  tree: Root;
  meta: {
    id: string | null;
    type: string | null;
    status: string | null;
    owner: string | null;
    revision: string | null;
    aliases: string[];
    title: string;
    language: string;
  };
  documentRecord: DocumentRecord | null;
  entities: EntityRecord[];
  evidence: EvidenceRecord[];
  domIds: Set<string>;
  authoredRefs: AuthoredRef[];
  rawLinks: RawHrefLink[];
  securityDiagnostics: Diagnostic[];
  metaDiagnostics: Diagnostic[];
}

export interface BacklinkEntry {
  from: string;
  relation: RelationName;
  inverseRelation: string;
  sourcePath: string;
  sourceAnchor: string;
  line: number;
}

export interface RedirectEntry {
  alias: string;
  targetId: string;
  targetPath: string;
  targetAnchor: string;
}

export interface ResolvedProject {
  snapshot: Snapshot;
  backlinks: Record<string, BacklinkEntry[]>;
  redirects: RedirectEntry[];
  resolvedHrefByKey: Map<string, string>;
  resolutionDiagnostics: Diagnostic[];
  documentsById: Map<string, DocumentRecord>;
  entitiesById: Map<string, EntityRecord>;
  aliasToId: Map<string, string>;
  extractedByPath: Map<string, ExtractedDocument>;
}

export interface TraceRow {
  requirementId: string;
  title: string;
  status: LifecycleStatus;
  modules: string[];
  designs: string[];
  testCases: string[];
  evidenceIds: string[];
  verificationStatus: 'planned' | 'pass' | 'stale' | 'fail';
}

export interface TraceReport {
  summary: {
    totalRequirements: number;
    approvedRequirements: number;
    designCoveredApproved: number;
    plannedVerified: number;
    executedPassed: number;
    staleCount: number;
    failedCount: number;
  };
  rows: TraceRow[];
}

export interface BuildManifestFile {
  path: string;
  sha256: string;
  bytes: number;
}

export interface BuildManifest {
  schemaVersion: string;
  generatorVersion: string;
  sourceRevision: string;
  buildHash: string;
  inputDocCount: number;
  entityCount: number;
  edgeCount: number;
  files: BuildManifestFile[];
}

export interface ValidateResult {
  valid: boolean;
  exitCode: 0 | 1 | 2 | 3;
  diagnostics: Diagnostic[];
  errorCount: number;
  warningCount: number;
  resolved: ResolvedProject;
  trace: TraceReport;
}

export interface BuildResult {
  valid: boolean;
  exitCode: 0 | 1 | 2 | 3;
  outDir: string;
  diagnostics: Diagnostic[];
  manifest: BuildManifest | null;
  preservedLastGood: boolean;
}

export interface ImpactNode {
  id: string;
  kind: string;
  title: string;
  depth: number;
  path: string[];
  relationPath: string[];
}

export interface ImpactResult {
  rootIds: string[];
  depth: number;
  limit: number;
  truncated: boolean;
  affected: ImpactNode[];
}

export interface ContextSection {
  id: string;
  kind: string;
  docId: string;
  title: string;
  status: LifecycleStatus;
  revision: number;
  hash: string;
  path: string;
  anchor: string;
  estimatedTokens: number;
  text: string;
}

export interface ContextResult {
  requestedIds: string[];
  approvedOnly: boolean;
  maxTokens: number;
  usedTokens: number;
  truncated: boolean;
  sections: ContextSection[];
  omittedIds: string[];
  unresolvedIds: string[];
}
