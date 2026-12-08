/**
 * Xuất mô hình sang LikeC4 DSL để xem tương tác (zoom, bấm, điều hướng) bằng `npx likec4 start`.
 * Bản xuất là sản phẩm phụ: nguồn chuẩn vẫn là docs/model/*.json và tài liệu HTML.
 */
import type { RefIndex } from './refs.js';
import { shortTitle } from './svg.js';
import type { ArchitectureModel, LayeredView } from './types.js';

function q(text: string): string {
  return `'${text.replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/\s+/g, ' ').trim()}'`;
}

function ident(key: string): string {
  return key.replace(/[^a-zA-Z0-9_]/g, '_').replace(/^([0-9])/, '_$1');
}

/**
 * @param linkBase thư mục (posix, tương đối rootDir) chứa tệp .c4 — để tính liên kết tương đối về tài liệu.
 */
export function exportLikeC4(model: ArchitectureModel, refs: RefIndex, linkBase: string): string {
  const out: string[] = [
    '// Sinh bởi `winddoc model export` từ docs/model/windagent.model.json và đồ thị ID của tài liệu.',
    '// Không sửa tay: chạy lại lệnh export sau khi đổi mô hình hoặc tài liệu.',
    '',
    'specification {',
    '  element person {',
    '    style {',
    '      shape person',
    '    }',
    '  }',
    '  element system',
    '  element container',
    '  element component',
    '  element store {',
    '    style {',
    '      shape storage',
    '    }',
    '  }',
    '  element external {',
    '    style {',
    '      color muted',
    '    }',
    '  }',
    '  element module {',
    '    style {',
    '      color secondary',
    '    }',
    '  }',
    '}',
    '',
    'model {',
  ];
  const link = (id: string | undefined) => {
    const href = id ? refs.href(id, linkBase, true) : undefined;
    return href ? [`    link ${href.replace(/ /g, '%20')}`] : [];
  };
  for (const el of model.elements) {
    out.push(`  ${ident(el.key)} = ${el.kind} ${q(el.title)} {`);
    if (el.tech) out.push(`    technology ${q(el.tech)}`);
    if (el.summary) out.push(`    description ${q(el.summary)}`);
    out.push(...link(el.ref), '  }');
  }
  const mods = refs.snapshot.entities.filter((e) => e.id.startsWith('MOD-')).sort((a, b) => (a.id < b.id ? -1 : 1));
  const modIdent = (id: string) => ident(id.toLowerCase());
  for (const m of mods) {
    out.push(`  ${modIdent(m.id)} = module ${q(`${m.id} · ${shortTitle(m.id, m.title)}`)} {`, ...link(m.id), '  }');
  }
  out.push('');
  for (const r of model.relations) out.push(`  ${ident(r.from)} -> ${ident(r.to)} ${q(r.label)}`);
  const modSet = new Set(mods.map((m) => m.id));
  for (const e of refs.snapshot.edges) {
    if (e.relation === 'depends-on' && modSet.has(e.from) && modSet.has(e.to)) out.push(`  ${modIdent(e.from)} -> ${modIdent(e.to)} 'phụ thuộc'`);
  }
  out.push('}', '', 'views {');
  const layered = model.views.filter((v): v is LayeredView => v.type === 'layered');
  layered.forEach((v, i) => {
    out.push(`  view ${i === 0 ? 'index' : ident(v.key)} {`, `    title ${q(v.title)}`);
    if (v.caption) out.push(`    description ${q(v.caption)}`);
    out.push(`    include ${v.rows.flat().map(ident).join(', ')}`, '  }');
  });
  if (mods.length) {
    out.push('  view modules {', `    title ${q('Phân rã module và phụ thuộc')}`, `    include ${mods.map((m) => modIdent(m.id)).join(', ')}`, '  }');
  }
  out.push('}', '');
  return out.join('\n');
}
