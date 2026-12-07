import fs from 'node:fs';
import Ajv2020Module from 'ajv/dist/2020.js';
import type { ValidateFunction } from 'ajv';
import { GENERATOR_VERSION, SCHEMA_VERSION } from '../constants.js';
import type {
  Diagnostic,
  DocumentRecord,
  EntityRecord,
  EvidenceRecord,
  ExtractedDocument,
  Snapshot,
  WindDocConfig,
} from '../types.js';

type AjvInstance = {
  compile: (schema: object) => ValidateFunction;
};
type AjvConstructor = new (opts?: { allErrors?: boolean; strict?: boolean }) => AjvInstance;

const AjvCtor = ((Ajv2020Module as unknown as { default?: AjvConstructor }).default ??
  (Ajv2020Module as unknown as AjvConstructor));

const configSchema = JSON.parse(
  fs.readFileSync(new URL('../../schemas/winddoc-config.schema.json', import.meta.url), 'utf8'),
) as object;

const snapshotSchema = JSON.parse(
  fs.readFileSync(new URL('../../schemas/ir-snapshot.schema.json', import.meta.url), 'utf8'),
) as object;

const ajv = new AjvCtor({ allErrors: true, strict: true });
const validateConfigFn = ajv.compile(configSchema);
const validateSnapshotFn = ajv.compile(snapshotSchema);

export function validateConfigSchema(rawConfig: unknown, file = 'winddoc.config.json'): Diagnostic[] {
  const ok = validateConfigFn(rawConfig);
  if (ok) return [];
  return (validateConfigFn.errors ?? []).map((err) => ({
    code: 'WD_CONFIG_SCHEMA_ERROR',
    severity: 'error',
    gate: 'Q01',
    message: `Config schema error at "${err.instancePath || '/'}": ${err.message ?? 'invalid value'}`,
    file,
  }));
}

export function validateSnapshotSchema(snapshot: Snapshot): Diagnostic[] {
  const ok = validateSnapshotFn(snapshot);
  if (ok) return [];
  return (validateSnapshotFn.errors ?? []).map((err) => ({
    code: 'WD_IR_SCHEMA_ERROR',
    severity: 'error',
    gate: 'Q04',
    message: `IR snapshot schema error at "${err.instancePath || '/'}": ${err.message ?? 'invalid value'}`,
    file: 'registry.json',
  }));
}

export interface RegistryBuild {
  documents: DocumentRecord[];
  entities: EntityRecord[];
  evidence: EvidenceRecord[];
  documentsById: Map<string, DocumentRecord>;
  entitiesById: Map<string, EntityRecord>;
  aliasToId: Map<string, string>;
  diagnostics: Diagnostic[];
}

export function buildRegistry(extractedDocs: ExtractedDocument[]): RegistryBuild {
  const diagnostics: Diagnostic[] = [];
  const documents: DocumentRecord[] = [];
  const entities: EntityRecord[] = [];
  const evidence: EvidenceRecord[] = [];
  const documentsById = new Map<string, DocumentRecord>();
  const entitiesById = new Map<string, EntityRecord>();
  const aliasToId = new Map<string, string>();

  for (const doc of extractedDocs) {
    if (doc.documentRecord) {
      const existing = documentsById.get(doc.documentRecord.id);
      const existingEntity = entitiesById.get(doc.documentRecord.id);
      if (existing) {
        diagnostics.push({
          code: 'WD_DUPLICATE_DOC_UID',
          severity: 'error',
          gate: 'Q01',
          message: `Duplicate document ID "${doc.documentRecord.id}" (also declared in ${existing.path})`,
          file: doc.relPath,
          line: 1,
          column: 1,
        });
      } else if (existingEntity) {
        diagnostics.push({
          code: 'WD_DOC_ENTITY_UID_COLLISION',
          severity: 'error',
          gate: 'Q01',
          message: `Document ID "${doc.documentRecord.id}" collides with entity at ${existingEntity.source.path}:${existingEntity.source.line}:${existingEntity.source.column}`,
          file: doc.relPath,
          line: 1,
          column: 1,
        });
      } else {
        documentsById.set(doc.documentRecord.id, doc.documentRecord);
        documents.push(doc.documentRecord);
        for (const alias of doc.documentRecord.aliases ?? []) {
          const prev = aliasToId.get(alias);
          if (prev && prev !== doc.documentRecord.id) {
            diagnostics.push({
              code: 'WD_DUPLICATE_ALIAS',
              severity: 'error',
              gate: 'Q02',
              message: `Alias "${alias}" maps to multiple IDs (${prev} and ${doc.documentRecord.id})`,
              file: doc.relPath,
              line: 1,
              column: 1,
            });
          } else {
            aliasToId.set(alias, doc.documentRecord.id);
          }
        }
      }
    }

    for (const ent of doc.entities) {
      if (documentsById.has(ent.id)) {
        const ownerDoc = documentsById.get(ent.id)!;
        diagnostics.push({
          code: 'WD_DOC_ENTITY_UID_COLLISION',
          severity: 'error',
          gate: 'Q01',
          message: `Entity ID "${ent.id}" collides with document ID in ${ownerDoc.path}`,
          file: doc.relPath,
          line: ent.source.line,
          column: ent.source.column,
        });
        continue;
      }

      const prevEnt = entitiesById.get(ent.id);
      if (prevEnt) {
        diagnostics.push({
          code: 'WD_DUPLICATE_ENTITY_UID',
          severity: 'error',
          gate: 'Q01',
          message: `Duplicate entity ID "${ent.id}" (previously defined at ${prevEnt.source.path}:${prevEnt.source.line}:${prevEnt.source.column})`,
          file: doc.relPath,
          line: ent.source.line,
          column: ent.source.column,
        });
        continue;
      }

      entitiesById.set(ent.id, ent);
      entities.push(ent);

      for (const alias of ent.aliases ?? []) {
        const prev = aliasToId.get(alias);
        if (prev && prev !== ent.id) {
          diagnostics.push({
            code: 'WD_DUPLICATE_ALIAS',
            severity: 'error',
            gate: 'Q02',
            message: `Alias "${alias}" maps to multiple IDs (${prev} and ${ent.id})`,
            file: doc.relPath,
            line: ent.source.line,
            column: ent.source.column,
          });
        } else {
          aliasToId.set(alias, ent.id);
        }
      }
    }

    for (const ev of doc.evidence) {
      evidence.push(ev);
    }
  }

  for (const [alias, target] of aliasToId) {
    const canonical = documentsById.get(alias) ?? entitiesById.get(alias);
    if (!canonical || canonical.id === target) continue;
    diagnostics.push({
      code: 'WD_ALIAS_UID_COLLISION',
      severity: 'error',
      gate: 'Q02',
      message: `Alias "${alias}" for "${target}" collides with a canonical UID`,
      file: 'source' in canonical ? canonical.source.path : canonical.path,
      line: 'source' in canonical ? canonical.source.line : 1,
      column: 'source' in canonical ? canonical.source.column : 1,
    });
  }

  documents.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  entities.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  evidence.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));

  return {
    documents,
    entities,
    evidence,
    documentsById,
    entitiesById,
    aliasToId,
    diagnostics,
  };
}

export function createEmptySnapshot(config: WindDocConfig, sourceRevision = 'worktree'): Snapshot {
  return {
    schemaVersion: config.schemaVersion || SCHEMA_VERSION,
    generatorVersion: GENERATOR_VERSION,
    sourceRevision,
    documents: [],
    entities: [],
    edges: [],
    evidence: [],
  };
}
