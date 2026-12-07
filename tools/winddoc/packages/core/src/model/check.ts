import fs from 'node:fs';
import Ajv2020Module from 'ajv/dist/2020.js';
import type { ValidateFunction } from 'ajv';
import type { Diagnostic } from '../types.js';
import type { RefIndex } from './refs.js';
import type { ArchitectureModel } from './types.js';

type AjvCtor = new (opts?: { allErrors?: boolean; strict?: boolean }) => { compile: (s: object) => ValidateFunction };
const Ajv = ((Ajv2020Module as unknown as { default?: AjvCtor }).default ?? (Ajv2020Module as unknown as AjvCtor));
const schema = JSON.parse(fs.readFileSync(new URL('../../schemas/winddoc-model.schema.json', import.meta.url), 'utf8')) as object;
const validateFn = new Ajv({ allErrors: true, strict: false }).compile(schema);

function diag(code: string, message: string, file: string, severity: 'error' | 'warning' = 'error'): Diagnostic {
  return { code, severity, gate: 'Q02', message, file };
}

/** Đọc và kiểm tra cấu trúc mô hình. Trả về model null nếu không dùng được. */
export function loadModel(absPath: string, relPath: string): { model: ArchitectureModel | null; diagnostics: Diagnostic[] } {
  if (!fs.existsSync(absPath)) {
    return { model: null, diagnostics: [diag('WD_MODEL_MISSING', `Không tìm thấy mô hình: ${relPath}`, relPath)] };
  }
  let raw: unknown;
  try {
    raw = JSON.parse(fs.readFileSync(absPath, 'utf8'));
  } catch (err) {
    return { model: null, diagnostics: [diag('WD_MODEL_JSON', `JSON không hợp lệ: ${(err as Error).message}`, relPath)] };
  }
  if (!validateFn(raw)) {
    // oneOf sinh nhiều lỗi con cho từng nhánh; giữ lỗi đầu tiên mỗi đường dẫn cho dễ đọc.
    const seen = new Set<string>();
    const diagnostics: Diagnostic[] = [];
    for (const e of validateFn.errors ?? []) {
      const at = e.instancePath || '/';
      if (seen.has(at)) continue;
      seen.add(at);
      diagnostics.push(diag('WD_MODEL_SCHEMA', `Sai cấu trúc tại "${at}": ${e.message ?? 'không hợp lệ'}`, relPath));
    }
    return { model: null, diagnostics: diagnostics.slice(0, 20) };
  }
  return { model: raw as ArchitectureModel, diagnostics: [] };
}

/** Kiểm tra tham chiếu: khóa phần tử, khóa view, và mọi `ref` phải là ID có trong tài liệu. */
export function checkModel(model: ArchitectureModel, relPath: string, refs: RefIndex): Diagnostic[] {
  const out: Diagnostic[] = [];
  const keys = new Set<string>();
  for (const el of model.elements) {
    if (keys.has(el.key)) out.push(diag('WD_MODEL_DUPLICATE_KEY', `Khóa phần tử trùng: ${el.key}`, relPath));
    keys.add(el.key);
  }
  const ref = (id: string | undefined, where: string) => {
    if (id && !refs.get(id)) out.push(diag('WD_MODEL_UNRESOLVED_REF', `${where} tham chiếu ID không tồn tại trong tài liệu: ${id}`, relPath));
  };
  const key = (k: string, where: string) => {
    if (!keys.has(k)) out.push(diag('WD_MODEL_UNKNOWN_KEY', `${where} dùng khóa phần tử không tồn tại: ${k}`, relPath));
  };
  for (const el of model.elements) ref(el.ref, `Phần tử "${el.key}"`);
  model.relations.forEach((r, i) => {
    key(r.from, `Quan hệ #${i + 1}`);
    key(r.to, `Quan hệ #${i + 1}`);
    ref(r.ref, `Quan hệ ${r.from}→${r.to}`);
  });
  const viewKeys = new Set<string>();
  for (const v of model.views) {
    if (viewKeys.has(v.key)) out.push(diag('WD_MODEL_DUPLICATE_KEY', `Khóa view trùng: ${v.key}`, relPath));
    viewKeys.add(v.key);
    const where = `View "${v.key}"`;
    switch (v.type) {
      case 'layered':
        v.rows.flat().forEach((k) => key(k, where));
        for (const z of v.zones ?? []) {
          if (z.from > z.to || z.to >= v.rows.length) out.push(diag('WD_MODEL_BAD_ZONE', `${where}: vùng "${z.title}" vượt số hàng`, relPath));
        }
        break;
      case 'sequence': {
        v.participants.forEach((k) => key(k, where));
        ref(v.ref, where);
        const ps = new Set(v.participants);
        v.steps.forEach((s, i) => {
          const ends = 'from' in s ? [s.from, s.to] : 'note' in s ? s.over : [];
          for (const k of ends) {
            if (!ps.has(k)) out.push(diag('WD_MODEL_UNKNOWN_KEY', `${where} bước ${i + 1}: "${k}" không nằm trong participants`, relPath));
          }
          if ('ref' in s) ref(s.ref, `${where} bước ${i + 1}`);
        });
        break;
      }
      case 'state': {
        ref(v.ref, where);
        const states = new Set(v.states.map((s) => s.key));
        const groups = new Set((v.groups ?? []).map((g) => g.key));
        for (const g of v.groups ?? []) for (const k of g.states) if (!states.has(k)) out.push(diag('WD_MODEL_UNKNOWN_KEY', `${where}: nhóm "${g.key}" chứa trạng thái lạ ${k}`, relPath));
        for (const t of v.transitions) {
          if (!states.has(t.from) && !groups.has(t.from)) out.push(diag('WD_MODEL_UNKNOWN_KEY', `${where}: chuyển trạng thái từ "${t.from}" không tồn tại`, relPath));
          if (!states.has(t.to)) out.push(diag('WD_MODEL_UNKNOWN_KEY', `${where}: chuyển trạng thái tới "${t.to}" không tồn tại`, relPath));
        }
        const cells = new Set<string>();
        for (const s of v.states) {
          const c = `${s.col},${s.row}`;
          if (cells.has(c)) out.push(diag('WD_MODEL_OVERLAP', `${where}: hai trạng thái cùng ô ${c}`, relPath));
          cells.add(c);
        }
        break;
      }
      case 'timeline':
        for (const t of v.tracks) for (const it of t.items) ref(it.ref, `${where} mốc "${it.title}"`);
        break;
      default:
        break;
    }
  }
  return out;
}
