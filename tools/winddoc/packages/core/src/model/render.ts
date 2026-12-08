/**
 * Sinh SVG tĩnh cho từng view của mô hình. Đầu ra là danh sách dòng HTML (figure + svg + mô tả chữ),
 * không có script, mọi liên kết là href thường tới anchor entity nên mở được qua file://.
 */
import type { EdgeRecord, EvidenceRecord, TraceReport } from '../types.js';
import { layoutColumns, layoutLayered, type BoxSize, type EdgeIn, type Placed, type RoutedEdge } from './layout.js';
import type { RefIndex } from './refs.js';
import { arrowHead, edgeLabel, esc, num, shortTitle, smoothPath, textWidth, wrap, type Pt } from './svg.js';
import type {
  ArchitectureModel,
  DerivedView,
  LayeredView,
  ModelElement,
  ModelView,
  SequenceView,
  StateView,
  TimelineItem,
  TimelineView,
} from './types.js';

export interface DiagramEnv {
  page: string;
  refs: RefIndex;
  trace: TraceReport;
}

interface Line {
  text: string;
  cls: 'dg-title' | 'dg-sub' | 'dg-id' | 'dg-tech';
}

interface NodeSpec {
  key: string;
  kind: string;
  lines: Line[];
  w: number;
  h: number;
  href?: string;
  tooltip?: string;
  tone?: string;
  status?: string;
}

const LINE_H: Record<Line['cls'], number> = { 'dg-title': 16, 'dg-sub': 15, 'dg-id': 14, 'dg-tech': 14 };
const STATUS_VI: Record<string, string> = {
  draft: 'nháp',
  'in-review': 'đang duyệt',
  approved: 'đã duyệt',
  superseded: 'bị thay thế',
  deprecated: 'ngừng dùng',
};

function sized(spec: Omit<NodeSpec, 'h'>, minH = 40): NodeSpec {
  const textH = spec.lines.reduce((s, l) => s + LINE_H[l.cls], 0);
  return { ...spec, h: Math.max(minH, textH + 18) };
}

function withOpt<T extends object>(base: T, extra: Record<string, string | undefined>): T {
  const out: Record<string, unknown> = { ...(base as Record<string, unknown>) };
  for (const [k, v] of Object.entries(extra)) if (v !== undefined) out[k] = v;
  return out as T;
}

function elementNode(el: ModelElement, env: DiagramEnv, width = 188): NodeSpec {
  const inner = width - 20;
  const lines: Line[] = wrap(el.title, inner, 13, { bold: true, maxLines: 2 }).map((t) => ({ text: t, cls: 'dg-title' as const }));
  if (el.tech) lines.push({ text: `[${el.tech}]`, cls: 'dg-tech' });
  if (el.summary) lines.push(...wrap(el.summary, inner, 12, { maxLines: 3 }).map((t) => ({ text: t, cls: 'dg-sub' as const })));
  const href = el.ref ? env.refs.href(el.ref, env.page) : undefined;
  return sized(
    withOpt({ key: el.key, kind: el.kind, lines, w: width } as Omit<NodeSpec, 'h'>, {
      href,
      tooltip: [el.title, el.ref].filter(Boolean).join(' · '),
    }),
  );
}

function entityNode(key: string, id: string, env: DiagramEnv, width: number, extra: Line[] = [], tone?: string): NodeSpec {
  const info = env.refs.get(id);
  const title = info ? shortTitle(id, info.title) : id;
  const lines: Line[] = [
    { text: id, cls: 'dg-id' },
    ...wrap(title, width - 18, 12.5, { bold: true, maxLines: 2 }).map((t) => ({ text: t, cls: 'dg-title' as const })),
    ...extra,
  ];
  return sized(
    withOpt({ key, kind: info?.kind ?? 'entity', lines, w: width } as Omit<NodeSpec, 'h'>, {
      href: env.refs.href(id, env.page),
      tooltip: `${id} · ${title}${info ? ` (${STATUS_VI[info.status] ?? info.status})` : ''}`,
      tone,
      status: info?.status,
    }),
    36,
  );
}

function renderNode(spec: NodeSpec, p: Placed): string[] {
  const attrs = [`class="dg-node"`, `data-kind="${esc(spec.kind)}"`];
  if (spec.tone) attrs.push(`data-tone="${esc(spec.tone)}"`);
  if (spec.status) attrs.push(`data-status="${esc(spec.status)}"`);
  const rx = spec.kind === 'person' ? 18 : 8;
  const body: string[] = [];
  if (spec.tooltip) body.push(`<title>${esc(spec.tooltip)}</title>`);
  body.push(`<rect x="${num(p.x)}" y="${num(p.y)}" width="${num(p.w)}" height="${num(p.h)}" rx="${rx}"/>`);
  if (spec.kind === 'store') {
    body.push(`<path class="dg-store-line" d="M${num(p.x)} ${num(p.y + 7)} H${num(p.x + p.w)}"/>`);
  }
  const textH = spec.lines.reduce((s, l) => s + LINE_H[l.cls], 0);
  let y = p.y + (p.h - textH) / 2;
  const cx = p.x + p.w / 2;
  for (const l of spec.lines) {
    y += LINE_H[l.cls];
    body.push(`<text class="${l.cls}" x="${num(cx)}" y="${num(y - 4)}" text-anchor="middle">${esc(l.text)}</text>`);
  }
  const inner = spec.href ? [`<a href="${esc(spec.href)}">`, ...body.map((b) => `  ${b}`), '</a>'] : body;
  return [`<g ${attrs.join(' ')}>`, ...inner.map((b) => `  ${b}`), '</g>'];
}

function renderEdge(r: RoutedEdge, kind: string): string[] {
  let d: string;
  if (r.quad) {
    const { start, control, end } = r.quad;
    d = `M${num(start.x)} ${num(start.y)} Q${num(control.x)} ${num(control.y)} ${num(end.x)} ${num(end.y)}`;
  } else {
    d = smoothPath(r.points, r.axis);
  }
  return [
    `<g class="dg-edge" data-kind="${esc(kind)}">`,
    `  <path d="${d}"/>`,
    `  <polygon class="dg-arrow" points="${arrowHead(r.tip, r.dir.x, r.dir.y)}"/>`,
    '</g>',
  ];
}

function svgOpen(title: string, w: number, h: number): string[] {
  return [
    `<svg class="dg" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${num(w)} ${num(h)}" width="${num(w)}" height="${num(h)}" aria-label="${esc(title)}">`,
    `  <title>${esc(title)}</title>`,
  ];
}

function figure(view: ModelView, svg: string[], alt: string[], note: string, legend?: string): string[] {
  const caption = view.caption ? ` ${esc(view.caption)}` : '';
  return [
    `<figure class="diagram" data-view="${esc(view.key)}">`,
    `  <div class="diagram-canvas" role="region" tabindex="0" aria-label="Sơ đồ: ${esc(view.title)}">`,
    ...svg.map((l) => `    ${l}`),
    '  </div>',
    `  <figcaption><strong>${esc(view.title)}.</strong>${caption}${legend ? ` <span class="dg-legend">${legend}</span>` : ''} <span class="dg-src">${note}</span></figcaption>`,
    '  <details class="dg-text">',
    '    <summary>Đọc sơ đồ dạng chữ</summary>',
    ...alt.map((l) => `    ${l}`),
    '  </details>',
    '</figure>',
  ];
}

function link(text: string, href: string | undefined): string {
  return href ? `<a href="${esc(href)}">${esc(text)}</a>` : esc(text);
}

const LEGEND = {
  call: '<span class="dg-key" data-kind="call">gọi</span>',
  event: '<span class="dg-key" data-kind="event">sự kiện</span>',
  ret: '<span class="dg-key" data-kind="return">trả về</span>',
  dep: '<span class="dg-key" data-kind="dep">phụ thuộc vào</span>',
};
const SRC_MODEL = 'Nguồn: <code>docs/model/windagent.model.json</code> · sinh bởi <code>winddoc sync</code>';
const SRC_DOCS = 'Nguồn: quan hệ <code>data-ref</code> trong tài liệu · tự cập nhật bởi <code>winddoc sync</code>';

// ---------------------------------------------------------------- layered (C4)

function renderLayered(model: ArchitectureModel, view: LayeredView, env: DiagramEnv): string[] {
  const els = new Map(model.elements.map((e) => [e.key, e]));
  const inView = new Set(view.rows.flat());
  const specs = new Map<string, NodeSpec>();
  for (const key of inView) {
    const el = els.get(key);
    if (el) specs.set(key, elementNode(el, env, el.kind === 'system' ? 232 : 188));
  }
  const rels = model.relations
    .map((r, id) => ({ ...r, id }))
    .filter((r) => inView.has(r.from) && inView.has(r.to) && specs.has(r.from) && specs.has(r.to));
  const zones = view.zones ?? [];
  const rowTopPad = view.rows.map((_, i) => (zones.some((z) => z.from === i) ? 30 : 0));
  const sizes = new Map<string, BoxSize>([...specs].map(([k, s]) => [k, { w: s.w, h: s.h }]));
  const lay = layoutLayered(
    view.rows.map((r) => r.filter((k) => specs.has(k))),
    sizes,
    rels.map((r) => ({ id: r.id, from: r.from, to: r.to })),
    { keepOrder: true, rowGap: 76, colGap: 40, margin: 28, rowTopPad },
  );

  const svg = svgOpen(view.title, lay.width, lay.height);
  if (zones.length) {
    svg.push('  <g class="dg-zones">');
    for (const z of zones) {
      const top = lay.rows[z.from]!.top - 30 - 6;
      const bottom = lay.rows[z.to]!.bottom + 14;
      svg.push(
        `    <g class="dg-zone" data-tone="${esc(z.tone)}">`,
        `      <rect x="8" y="${num(top)}" width="${num(lay.width - 16)}" height="${num(bottom - top)}" rx="10"/>`,
        `      <text class="dg-zone-title" x="20" y="${num(top + 18)}">${esc(z.title)}</text>`,
        '    </g>',
      );
    }
    svg.push('  </g>');
  }
  svg.push('  <g class="dg-edges">');
  for (const r of rels) {
    const routed = lay.edges.get(r.id);
    if (routed) svg.push(...renderEdge(routed, r.kind ?? 'call').map((l) => `    ${l}`));
  }
  svg.push('  </g>', '  <g class="dg-nodes">');
  for (const [k, s] of specs) svg.push(...renderNode(s, lay.nodes.get(k)!).map((l) => `    ${l}`));
  svg.push('  </g>', '  <g class="dg-labels">');
  // Hai chiều giữa cùng cặp nút: đặt nhãn về hai phía đường để không chồng nhau.
  const pairKey = (a: string, b: string) => (a < b ? `${a}|${b}` : `${b}|${a}`);
  const sideOf = new Map<number, -1 | 0 | 1>();
  const byPair = new Map<string, typeof rels>();
  for (const r of rels) byPair.set(pairKey(r.from, r.to), [...(byPair.get(pairKey(r.from, r.to)) ?? []), r]);
  for (const group of byPair.values()) {
    if (group.length < 2) continue;
    const sorted = [...group].sort((a, b) => (lay.edges.get(a.id)?.labelAt.x ?? 0) - (lay.edges.get(b.id)?.labelAt.x ?? 0));
    sorted.forEach((r, i) => sideOf.set(r.id, i === 0 ? -1 : i === sorted.length - 1 ? 1 : 0));
  }
  for (const r of rels) {
    const routed = lay.edges.get(r.id);
    if (routed) svg.push(...edgeLabel(routed.labelAt.x, routed.labelAt.y, r.label, r.ref ? env.refs.href(r.ref, env.page) : undefined, sideOf.get(r.id) ?? 0).map((l) => `    ${l}`));
  }
  svg.push('  </g>', '</svg>');

  const alt: string[] = ['<ul>'];
  view.rows.forEach((row, i) => {
    const zone = zones.find((z) => i >= z.from && i <= z.to);
    const names = row
      .map((k) => els.get(k))
      .filter((e): e is ModelElement => !!e)
      .map((e) => `${link(e.title, e.ref ? env.refs.href(e.ref, env.page) : undefined)}${e.summary ? ` — ${esc(e.summary)}` : ''}`);
    alt.push(`  <li>${zone ? `<strong>${esc(zone.title)}:</strong> ` : ''}${names.join('; ')}</li>`);
  });
  alt.push('</ul>', '<ul>');
  for (const r of rels) {
    alt.push(`  <li>${esc(els.get(r.from)!.title)} → ${esc(els.get(r.to)!.title)}: ${link(r.label, r.ref ? env.refs.href(r.ref, env.page) : undefined)}</li>`);
  }
  alt.push('</ul>');
  const kinds = new Set(rels.map((r) => r.kind ?? 'call'));
  const legend = [kinds.has('call') ? LEGEND.call : '', kinds.has('event') ? LEGEND.event : '', kinds.has('data') ? '<span class="dg-key" data-kind="data">dữ liệu</span>' : '']
    .filter(Boolean)
    .join(' ');
  return figure(view, svg, alt, SRC_MODEL, legend);
}

// ---------------------------------------------------------------- derived: modules

function edgesOf(env: DiagramEnv, relation: EdgeRecord['relation']): EdgeRecord[] {
  return env.refs.snapshot.edges.filter((e) => e.relation === relation);
}

function isKind(env: DiagramEnv, id: string, kind: string, prefix: string): boolean {
  const info = env.refs.get(id);
  return info ? info.kind === kind || id.startsWith(prefix) : id.startsWith(prefix);
}

function renderModules(view: DerivedView, env: DiagramEnv): string[] {
  const mods = env.refs.snapshot.entities.filter((e) => isKind(env, e.id, 'module', 'MOD-')).map((e) => e.id).sort();
  const modSet = new Set(mods);
  const deps = edgesOf(env, 'depends-on').filter((e) => modSet.has(e.from) && modSet.has(e.to));
  // Nền móng: module mà mọi module khác đều phụ thuộc → vẽ thành thanh đáy thay vì n-1 mũi tên.
  const foundation = mods.length >= 4 ? mods.filter((m) => deps.filter((d) => d.to === m).length >= mods.length - 1) : [];
  const graphMods = mods.filter((m) => !foundation.includes(m));
  const gEdges = deps.filter((d) => !foundation.includes(d.to) && !foundation.includes(d.from));
  const rank = new Map<string, number>(graphMods.map((m) => [m, 0]));
  for (let i = 0; i < graphMods.length; i++) {
    for (const e of gEdges) rank.set(e.to, Math.max(rank.get(e.to)!, rank.get(e.from)! + 1));
  }
  const rows: string[][] = [];
  for (const m of graphMods) {
    const r = Math.min(rank.get(m)!, graphMods.length);
    (rows[r] ??= []).push(m);
  }
  const denseRows = rows.filter((r) => r && r.length);
  const specs = new Map(graphMods.map((m) => [m, entityNode(m, m, env, 196)]));
  const lay = layoutLayered(
    denseRows,
    new Map([...specs].map(([k, s]) => [k, { w: s.w, h: s.h }])),
    gEdges.map((e, id) => ({ id, from: e.from, to: e.to })),
    { keepOrder: false, rowGap: 52, colGap: 34, margin: 24 },
  );
  const footH = foundation.length ? 58 : 0;
  const height = lay.height + footH;
  const svg = svgOpen(view.title, lay.width, height);
  svg.push('  <g class="dg-edges">');
  gEdges.forEach((_, id) => {
    const r = lay.edges.get(id);
    if (r) svg.push(...renderEdge(r, 'dep').map((l) => `    ${l}`));
  });
  svg.push('  </g>', '  <g class="dg-nodes">');
  for (const [k, s] of specs) svg.push(...renderNode(s, lay.nodes.get(k)!).map((l) => `    ${l}`));
  foundation.forEach((f, i) => {
    const info = env.refs.get(f);
    const title = info ? shortTitle(f, info.title) : f;
    const y = lay.height - 6 + i * 0;
    const spec: NodeSpec = withOpt(
      { key: f, kind: 'module', lines: [{ text: `${f} · ${title}`, cls: 'dg-title' }, { text: 'Nền chung: mọi module phía trên đều phụ thuộc', cls: 'dg-sub' }], w: lay.width - 48, h: 46 } as NodeSpec,
      { href: env.refs.href(f, env.page), tooltip: `${f} · ${title}`, status: info?.status, tone: 'base' },
    );
    svg.push(...renderNode(spec, { key: f, x: 24, y, w: lay.width - 48, h: 46, row: 0, dummy: false }).map((l) => `    ${l}`));
  });
  svg.push('  </g>', '</svg>');

  const alt = ['<ul>'];
  for (const m of mods) {
    const out = deps.filter((d) => d.from === m).map((d) => d.to).sort();
    alt.push(`  <li>${link(m, env.refs.href(m, env.page))} ${esc(shortTitle(m, env.refs.get(m)?.title ?? m))}: ${out.length ? `phụ thuộc ${out.map((o) => link(o, env.refs.href(o, env.page))).join(', ')}` : 'không phụ thuộc module nào'}</li>`);
  }
  alt.push('</ul>');
  return figure(view, svg, alt, SRC_DOCS, LEGEND.dep);
}

// ---------------------------------------------------------------- derived: events

function renderEvents(view: DerivedView, env: DiagramEnv): string[] {
  const emits = edgesOf(env, 'emits');
  const consumes = edgesOf(env, 'consumes');
  const events = [...new Set([...emits.map((e) => e.to), ...consumes.map((e) => e.to)])].sort();
  const emitters = [...new Set(emits.map((e) => e.from))].sort();
  const consumers = [...new Set(consumes.map((e) => e.from))].sort();
  const specs = new Map<string, NodeSpec>();
  for (const m of emitters) specs.set(`e:${m}`, entityNode(`e:${m}`, m, env, 186));
  for (const ev of events) specs.set(`v:${ev}`, entityNode(`v:${ev}`, ev, env, 200));
  for (const m of consumers) specs.set(`c:${m}`, entityNode(`c:${m}`, m, env, 186));
  const edges: EdgeIn[] = [
    ...emits.map((e, i) => ({ id: i, from: `e:${e.from}`, to: `v:${e.to}` })),
    ...consumes.map((e, i) => ({ id: emits.length + i, from: `v:${e.to}`, to: `c:${e.from}` })),
  ];
  const lay = layoutColumns(
    [
      { title: 'Module phát', keys: emitters.map((m) => `e:${m}`) },
      { title: 'Sự kiện', keys: events.map((v) => `v:${v}`), fixed: true },
      { title: 'Module nhận', keys: consumers.map((m) => `c:${m}`) },
    ],
    new Map([...specs].map(([k, s]) => [k, { w: s.w, h: s.h }])),
    edges,
    { colGap: 96, rowGap: 12 },
  );
  const svg = svgOpen(view.title, lay.width, lay.height);
  for (const c of lay.columns) svg.push(`  <text class="dg-col-title" x="${num(c.x + c.w / 2)}" y="34" text-anchor="middle">${esc(c.title)}</text>`);
  svg.push('  <g class="dg-edges">');
  for (const e of edges) {
    const r = lay.edges.get(e.id);
    if (r) svg.push(...renderEdge(r, 'event').map((l) => `    ${l}`));
  }
  svg.push('  </g>', '  <g class="dg-nodes">');
  for (const [k, s] of specs) svg.push(...renderNode(s, lay.nodes.get(k)!).map((l) => `    ${l}`));
  svg.push('  </g>', '</svg>');
  const alt = ['<ul>'];
  for (const ev of events) {
    const by = emits.filter((e) => e.to === ev).map((e) => link(e.from, env.refs.href(e.from, env.page)));
    const to = consumes.filter((e) => e.to === ev).map((e) => link(e.from, env.refs.href(e.from, env.page)));
    alt.push(`  <li>${link(ev, env.refs.href(ev, env.page))} ${esc(shortTitle(ev, env.refs.get(ev)?.title ?? ev))}: phát bởi ${by.join(', ') || '—'}; nhận bởi ${to.join(', ') || '—'}</li>`);
  }
  alt.push('</ul>');
  return figure(view, svg, alt, SRC_DOCS, LEGEND.event);
}

// ---------------------------------------------------------------- derived: trace

function evidenceTone(tc: string, env: DiagramEnv): string {
  const snap = env.refs.snapshot;
  const ids = new Set(snap.edges.filter((e) => e.from === tc && e.relation === 'evidenced-by').map((e) => e.to));
  const recs: EvidenceRecord[] = snap.evidence.filter((r) => ids.has(r.id) || r.testId === tc);
  if (recs.length === 0) return 'none';
  if (recs.some((r) => r.result === 'fail' || r.result === 'error')) return 'err';
  if (recs.every((r) => r.result === 'pass')) return 'ok';
  return 'warn';
}

function renderTrace(view: DerivedView, env: DiagramEnv): string[] {
  const snap = env.refs.snapshot;
  const traced = new Set(['allocated-to', 'verified-by', 'specified-by']);
  const isReq = (id: string) => /^(REQ|NFR|SEC)-/.test(id);
  const relEdges = snap.edges.filter((e) => traced.has(e.relation) && isReq(e.from));
  const reqs = [...new Set(relEdges.map((e) => e.from))].sort();
  const alloc = relEdges.filter((e) => e.relation === 'allocated-to');
  const verify = relEdges.filter((e) => e.relation === 'verified-by');
  const spec = relEdges.filter((e) => e.relation === 'specified-by');
  const mods = [...new Set(alloc.map((e) => e.to))].sort();
  const tcs = [...new Set(verify.map((e) => e.to))].sort();
  const rowByReq = new Map(env.trace.rows.map((r) => [r.requirementId, r]));
  const toneOfReq = (id: string) => {
    const v = rowByReq.get(id)?.verificationStatus;
    return v === 'pass' ? 'ok' : v === 'fail' ? 'err' : v === 'stale' ? 'warn' : undefined;
  };

  const specs = new Map<string, NodeSpec>();
  for (const m of mods) specs.set(`m:${m}`, entityNode(`m:${m}`, m, env, 178));
  for (const r of reqs) {
    const s = spec.filter((e) => e.from === r).map((e) => e.to);
    specs.set(`r:${r}`, entityNode(`r:${r}`, r, env, 230, s.length ? [{ text: `Đặc tả: ${s.join(', ')}`, cls: 'dg-tech' }] : [], toneOfReq(r)));
  }
  for (const t of tcs) specs.set(`t:${t}`, entityNode(`t:${t}`, t, env, 190, [], evidenceTone(t, env)));
  const edges: EdgeIn[] = [
    ...alloc.map((e, i) => ({ id: i, from: `r:${e.from}`, to: `m:${e.to}` })),
    ...verify.map((e, i) => ({ id: alloc.length + i, from: `r:${e.from}`, to: `t:${e.to}` })),
  ];
  const lay = layoutColumns(
    [
      { title: 'Module chịu trách nhiệm', keys: mods.map((m) => `m:${m}`) },
      { title: 'Yêu cầu · NFR · Bảo mật', keys: reqs.map((r) => `r:${r}`), fixed: true },
      { title: 'Ca kiểm thử', keys: tcs.map((t) => `t:${t}`) },
    ],
    new Map([...specs].map(([k, s]) => [k, { w: s.w, h: s.h }])),
    edges,
    { colGap: 84, rowGap: 10 },
  );
  const svg = svgOpen(view.title, lay.width, lay.height);
  for (const c of lay.columns) svg.push(`  <text class="dg-col-title" x="${num(c.x + c.w / 2)}" y="34" text-anchor="middle">${esc(c.title)}</text>`);
  svg.push('  <g class="dg-edges">');
  for (const e of edges) {
    const r = lay.edges.get(e.id);
    if (r) svg.push(...renderEdge(r, e.id < alloc.length ? 'alloc' : 'verify').map((l) => `    ${l}`));
  }
  svg.push('  </g>', '  <g class="dg-nodes">');
  for (const [k, s] of specs) svg.push(...renderNode(s, lay.nodes.get(k)!).map((l) => `    ${l}`));
  svg.push('  </g>', '</svg>');

  const sum = env.trace.summary;
  const withEvidencePass = tcs.filter((t) => evidenceTone(t, env) === 'ok').length;
  const alt = [
    `<p>${reqs.length} mục được truy vết; ${sum.plannedVerified}/${sum.totalRequirements} yêu cầu và NFR đã có ca kiểm thử; ${sum.executedPassed} có bằng chứng đạt; ${withEvidencePass}/${tcs.length} ca kiểm thử có bằng chứng đạt.</p>`,
    '<table>',
    '  <thead><tr><th scope="col">Mục</th><th scope="col">Module</th><th scope="col">Đặc tả</th><th scope="col">Ca kiểm thử</th></tr></thead>',
    '  <tbody>',
  ];
  const ln = (id: string) => link(id, env.refs.href(id, env.page));
  for (const r of reqs) {
    const cells = [alloc, spec, verify].map((list) => list.filter((e) => e.from === r).map((e) => ln(e.to)).join(', ') || '—');
    alt.push(`    <tr><th scope="row">${ln(r)}</th><td>${cells[0]}</td><td>${cells[1]}</td><td>${cells[2]}</td></tr>`);
  }
  alt.push('  </tbody>', '</table>');
  const legend =
    '<span class="dg-key" data-kind="alloc">giao cho module</span> <span class="dg-key" data-kind="verify">kiểm bằng ca</span> <span class="dg-key" data-tone="none">ca chưa có bằng chứng</span> <span class="dg-key" data-tone="ok">bằng chứng đạt</span>';
  return figure(view, svg, alt, SRC_DOCS, legend);
}

// ---------------------------------------------------------------- sequence

const MSG_W = 190;

function renderSequence(model: ArchitectureModel, view: SequenceView, env: DiagramEnv): string[] {
  const els = new Map(model.elements.map((e) => [e.key, e]));
  const parts = view.participants;
  const idx = new Map(parts.map((p, i) => [p, i]));
  const headW = parts.map((p) => Math.min(150, Math.max(104, textWidth(els.get(p)?.title ?? p, 12.5, { bold: true }) + 22)));
  const gaps = parts.slice(1).map((_, i) => Math.max(124, (headW[i]! + headW[i + 1]!) / 2 + 16));
  let selfExtra = 0;
  let n = 0;
  const labelOf = new Map<number, string>();
  view.steps.forEach((s, si) => {
    if (!('from' in s)) return;
    n++;
    const text = `${n}. ${s.label}`;
    labelOf.set(si, text);
    const a = idx.get(s.from) ?? 0;
    const b = idx.get(s.to) ?? 0;
    const lw = Math.max(...wrap(text, MSG_W, 11.5, { maxLines: 2 }).map((l) => textWidth(l, 11.5))) + 24;
    if (a === b) {
      if (a < gaps.length) gaps[a] = Math.max(gaps[a]!, lw + 40);
      else selfExtra = Math.max(selfExtra, lw + 40);
      return;
    }
    const lo = Math.min(a, b);
    const hi = Math.max(a, b);
    const have = gaps.slice(lo, hi).reduce((x, y) => x + y, 0);
    if (have < lw) for (let g = lo; g < hi; g++) gaps[g]! += (lw - have) / (hi - lo);
  });
  const margin = 24;
  const xs: number[] = [];
  let x = margin + headW[0]! / 2;
  parts.forEach((_, i) => {
    if (i > 0) x += gaps[i - 1]!;
    xs.push(x);
  });
  const width = xs[xs.length - 1]! + headW[headW.length - 1]! / 2 + margin + selfExtra;
  const headTop = 16;
  const headH = 44;
  let y = headTop + headH + 26;
  const body: string[] = [];
  const labels: string[] = [];
  const stepsAlt: string[] = [];
  view.steps.forEach((s, si) => {
    if ('section' in s) {
      y += 6;
      const tw = textWidth(s.section, 11.5, { bold: true }) + 16;
      body.push(
        `<g class="dg-section">`,
        `  <path d="M${margin} ${num(y)} H${num(width - margin)}"/>`,
        `  <rect x="${margin}" y="${num(y - 11)}" width="${num(tw)}" height="22" rx="4"/>`,
        `  <text x="${margin + 8}" y="${num(y + 4)}">${esc(s.section)}</text>`,
        '</g>',
      );
      stepsAlt.push(`  <li class="dg-alt-section"><strong>${esc(s.section)}</strong></li>`);
      y += 30;
      return;
    }
    if ('note' in s) {
      const ids = s.over.map((p) => idx.get(p) ?? 0);
      const left = xs[Math.min(...ids)]! - (ids.length > 1 ? 50 : 90);
      const right = xs[Math.max(...ids)]! + (ids.length > 1 ? 50 : 90);
      const lines = wrap(s.note, right - left - 20, 12);
      const h = lines.length * 15 + 14;
      body.push(`<g class="dg-note">`, `  <rect x="${num(left)}" y="${num(y - 8)}" width="${num(right - left)}" height="${num(h)}" rx="4"/>`);
      lines.forEach((l, i) => body.push(`  <text x="${num((left + right) / 2)}" y="${num(y + 8 + i * 15)}" text-anchor="middle">${esc(l)}</text>`));
      body.push('</g>');
      stepsAlt.push(`  <li class="dg-alt-note"><em>${esc(s.note)}</em></li>`);
      y += h + 14;
      return;
    }
    const a = xs[idx.get(s.from) ?? 0]!;
    const b = xs[idx.get(s.to) ?? 0]!;
    const kind = s.kind ?? 'call';
    const text = labelOf.get(si)!;
    const lines = wrap(text, MSG_W, 11.5, { maxLines: 2 });
    y += (lines.length - 1) * 14;
    const href = s.ref ? env.refs.href(s.ref, env.page) : undefined;
    if (a === b) {
      const d = `M${num(a)} ${num(y)} H${num(a + 34)} V${num(y + 18)} H${num(a + 6)}`;
      body.push(`<g class="dg-msg" data-kind="${kind}">`, `  <path d="${d}"/>`, `  <polygon class="dg-arrow" points="${arrowHead({ x: a, y: y + 18 }, -1, 0)}"/>`, '</g>');
      lines.forEach((l, i) => labels.push(`<text class="dg-msg-label" x="${num(a + 42)}" y="${num(y + 4 - (lines.length - 1 - i) * 14)}">${esc(l)}</text>`));
      y += 18;
    } else {
      const dir = b > a ? 1 : -1;
      body.push(
        `<g class="dg-msg" data-kind="${kind}">`,
        `  <path d="M${num(a)} ${num(y)} H${num(b - dir * 7)}"/>`,
        `  <polygon class="dg-arrow" points="${arrowHead({ x: b, y }, dir, 0)}"/>`,
        '</g>',
      );
      const mid = (a + b) / 2;
      const labelLines = lines.map((l, i) => `<text class="dg-msg-label" x="${num(mid)}" y="${num(y - 6 - (lines.length - 1 - i) * 14)}" text-anchor="middle">${esc(l)}</text>`);
      labels.push(...(href ? [`<a href="${esc(href)}">`, ...labelLines.map((l) => `  ${l}`), '</a>'] : labelLines));
    }
    const fromT = els.get(s.from)?.title ?? s.from;
    const toT = els.get(s.to)?.title ?? s.to;
    stepsAlt.push(`  <li>${esc(fromT)} → ${esc(toT)}: ${link(s.label, href)}${kind === 'event' ? ' <small>(sự kiện)</small>' : kind === 'return' ? ' <small>(trả về)</small>' : ''}</li>`);
    y += 40;
  });
  const height = y + 4;
  const svg = svgOpen(view.title, width, height);
  svg.push('  <g class="dg-lifelines">');
  xs.forEach((cx) => svg.push(`    <path d="M${num(cx)} ${headTop + headH} V${num(height - 10)}"/>`));
  svg.push('  </g>', '  <g class="dg-nodes">');
  parts.forEach((p, i) => {
    const el = els.get(p);
    const lines = wrap(el?.title ?? p, headW[i]! - 14, 12.5, { bold: true, maxLines: 2 }).map((t) => ({ text: t, cls: 'dg-title' as const }));
    const spec: NodeSpec = withOpt({ key: p, kind: el?.kind ?? 'container', lines, w: headW[i]!, h: headH } as NodeSpec, {
      href: el?.ref ? env.refs.href(el.ref, env.page) : undefined,
      tooltip: el?.summary ?? el?.title,
    });
    svg.push(...renderNode(spec, { key: p, x: xs[i]! - headW[i]! / 2, y: headTop, w: headW[i]!, h: headH, row: 0, dummy: false }).map((l) => `    ${l}`));
  });
  svg.push('  </g>', '  <g class="dg-messages">', ...body.map((l) => `    ${l}`), '  </g>', '  <g class="dg-labels">', ...labels.map((l) => `    ${l}`), '  </g>', '</svg>');
  const alt = ['<ol class="dg-steps">', ...stepsAlt, '</ol>'];
  const refNote = view.ref ? ` · Đặc tả: ${link(view.ref, env.refs.href(view.ref, env.page))}` : '';
  return figure(view, svg, alt, `${SRC_MODEL}${refNote}`, `${LEGEND.call} ${LEGEND.event} ${LEGEND.ret}`);
}

// ---------------------------------------------------------------- state machine

function rayToRect(cx: number, cy: number, hw: number, hh: number, dx: number, dy: number): Pt {
  const t = Math.min(dx === 0 ? Infinity : hw / Math.abs(dx), dy === 0 ? Infinity : hh / Math.abs(dy));
  return { x: cx + dx * t, y: cy + dy * t };
}

function renderState(view: StateView, env: DiagramEnv): string[] {
  const bw = Math.max(140, ...view.states.map((s) => textWidth(s.title, 13, { bold: true }) + 28));
  const cw = bw + 64;
  const rh = 86;
  const bh = 42;
  const margin = 24;
  const groups = view.groups ?? [];
  const offX = margin + 44;
  const offY = margin + (groups.length ? 30 : 0);
  const pos = new Map(view.states.map((s) => [s.key, { cx: offX + s.col * cw + bw / 2, cy: offY + s.row * rh + bh / 2 }]));
  const gRect = new Map(
    groups.map((g) => {
      const ps = g.states.map((k) => pos.get(k)).filter((p): p is { cx: number; cy: number } => !!p);
      const x1 = Math.min(...ps.map((p) => p.cx)) - bw / 2 - 16;
      const x2 = Math.max(...ps.map((p) => p.cx)) + bw / 2 + 16;
      const y1 = Math.min(...ps.map((p) => p.cy)) - bh / 2 - 28;
      const y2 = Math.max(...ps.map((p) => p.cy)) + bh / 2 + 14;
      return [g.key, { x1, x2, y1, y2 }];
    }),
  );
  const maxCol = Math.max(...view.states.map((s) => s.col));
  const maxRow = Math.max(...view.states.map((s) => s.row));
  const width = offX + maxCol * cw + bw + margin + 60;
  const height = offY + maxRow * rh + bh + margin;
  const svg = svgOpen(view.title, width, height);
  svg.push('  <g class="dg-zones">');
  for (const g of groups) {
    const r = gRect.get(g.key)!;
    svg.push(
      '    <g class="dg-group">',
      `      <rect x="${num(r.x1)}" y="${num(r.y1)}" width="${num(r.x2 - r.x1)}" height="${num(r.y2 - r.y1)}" rx="12"/>`,
      `      <text class="dg-zone-title" x="${num(r.x1 + 12)}" y="${num(r.y1 + 18)}">${esc(g.title)}</text>`,
      '    </g>',
    );
  }
  svg.push('  </g>', '  <g class="dg-edges">');
  const labels: string[] = [];
  const alt: string[] = ['<ul>'];
  const titleOf = (k: string) => view.states.find((s) => s.key === k)?.title ?? groups.find((g) => g.key === k)?.title ?? k;
  for (const t of view.transitions) {
    const target = pos.get(t.to);
    if (!target) continue;
    let start: Pt;
    let srcCenter: Pt;
    const g = gRect.get(t.from);
    if (g) {
      if (target.cy > g.y2) srcCenter = { x: Math.min(Math.max(target.cx, g.x1 + 20), g.x2 - 20), y: g.y2 };
      else if (target.cx > g.x2) srcCenter = { x: g.x2, y: Math.min(Math.max(target.cy, g.y1 + 20), g.y2 - 20) };
      else srcCenter = { x: Math.min(Math.max(target.cx, g.x1 + 20), g.x2 - 20), y: g.y1 };
      start = srcCenter;
    } else {
      const s = pos.get(t.from);
      if (!s) continue;
      srcCenter = { x: s.cx, y: s.cy };
      start = srcCenter;
    }
    const end0 = { x: target.cx, y: target.cy };
    const mid = { x: (srcCenter.x + end0.x) / 2, y: (srcCenter.y + end0.y) / 2 };
    const len = Math.hypot(end0.x - srcCenter.x, end0.y - srcCenter.y) || 1;
    const nx = -(end0.y - srcCenter.y) / len;
    const ny = (end0.x - srcCenter.x) / len;
    const bend = t.bend ?? 0;
    const control = { x: mid.x + nx * bend, y: mid.y + ny * bend };
    if (!g) start = rayToRect(srcCenter.x, srcCenter.y, bw / 2, bh / 2, control.x - srcCenter.x, control.y - srcCenter.y);
    const end = rayToRect(end0.x, end0.y, bw / 2, bh / 2, control.x - end0.x, control.y - end0.y);
    const dx = end.x - control.x;
    const dy = end.y - control.y;
    const dl = Math.hypot(dx, dy) || 1;
    const endPath = { x: end.x - (dx / dl) * 6, y: end.y - (dy / dl) * 6 };
    const d = bend
      ? `M${num(start.x)} ${num(start.y)} Q${num(control.x)} ${num(control.y)} ${num(endPath.x)} ${num(endPath.y)}`
      : `M${num(start.x)} ${num(start.y)} L${num(endPath.x)} ${num(endPath.y)}`;
    svg.push('    <g class="dg-edge" data-kind="transition">', `      <path d="${d}"/>`, `      <polygon class="dg-arrow" points="${arrowHead(end, dx, dy)}"/>`, '    </g>');
    if (t.label) {
      const lp = bend
        ? { x: 0.25 * start.x + 0.5 * control.x + 0.25 * end.x, y: 0.25 * start.y + 0.5 * control.y + 0.25 * end.y }
        : { x: (start.x + end.x) / 2, y: (start.y + end.y) / 2 };
      labels.push(...edgeLabel(lp.x, lp.y, t.label));
    }
    alt.push(`  <li>${esc(titleOf(t.from))} → ${esc(titleOf(t.to))}${t.label ? `: ${esc(t.label)}` : ''}</li>`);
  }
  alt.push('</ul>');
  svg.push('  </g>', '  <g class="dg-nodes">');
  for (const s of view.states) {
    const p = pos.get(s.key)!;
    const x0 = p.cx - bw / 2;
    const y0 = p.cy - bh / 2;
    const attrs = [`class="dg-node dg-state"`, `data-kind="state"`];
    if (s.tone) attrs.push(`data-tone="${s.tone}"`);
    svg.push(`    <g ${attrs.join(' ')}>`, `      <rect x="${num(x0)}" y="${num(y0)}" width="${bw}" height="${bh}" rx="21"/>`);
    if (s.final) svg.push(`      <rect class="dg-final" x="${num(x0 + 3)}" y="${num(y0 + 3)}" width="${bw - 6}" height="${bh - 6}" rx="18"/>`);
    svg.push(`      <text class="dg-title" x="${num(p.cx)}" y="${num(p.cy + 4.5)}" text-anchor="middle">${esc(s.title)}</text>`, '    </g>');
    if (s.initial) {
      svg.push(
        '    <g class="dg-edge" data-kind="transition">',
        `      <circle class="dg-start" cx="${num(x0 - 34)}" cy="${num(p.cy)}" r="6"/>`,
        `      <path d="M${num(x0 - 28)} ${num(p.cy)} H${num(x0 - 6)}"/>`,
        `      <polygon class="dg-arrow" points="${arrowHead({ x: x0, y: p.cy }, 1, 0)}"/>`,
        '    </g>',
      );
    }
  }
  svg.push('  </g>', '  <g class="dg-labels">', ...labels.map((l) => `    ${l}`), '  </g>', '</svg>');
  const terminal = view.states.filter((s) => s.final).map((s) => esc(s.title));
  if (terminal.length) alt.push(`<p>Trạng thái kết thúc: ${terminal.join(', ')}.</p>`);
  const notes = [view.source ? `Khớp mã: <code>${esc(view.source)}</code>` : '', view.ref ? `Quyết định: ${link(view.ref, env.refs.href(view.ref, env.page))}` : '']
    .filter(Boolean)
    .join(' · ');
  return figure(view, svg, alt, `${SRC_MODEL}${notes ? ` · ${notes}` : ''}`, '<span class="dg-key" data-kind="final">viền đôi = kết thúc</span>');
}

// ---------------------------------------------------------------- timeline

function itemState(item: TimelineItem, env: DiagramEnv): 'done' | 'active' | 'planned' {
  if (item.state) return item.state;
  if (!item.ref) return 'planned';
  const info = env.refs.get(item.ref);
  if (!info) return 'planned';
  return info.status === 'approved' ? 'done' : 'active';
}

const STATE_VI = { done: 'Xong', active: 'Đang làm', planned: 'Kế hoạch' } as const;

function renderTimeline(view: TimelineView, env: DiagramEnv): string[] {
  const cardW = 158;
  const gap = 16;
  const margin = 24;
  const svg: string[] = [];
  const alt: string[] = [];
  let y = margin;
  let width = 0;
  const body: string[] = [];
  for (const track of view.tracks) {
    body.push(`<text class="dg-col-title" x="${margin}" y="${num(y + 12)}">${esc(track.title)}</text>`);
    const railY = y + 34;
    const n = track.items.length;
    const trackW = n * cardW + (n - 1) * gap;
    width = Math.max(width, margin * 2 + trackW);
    body.push(`<path class="dg-rail" d="M${margin} ${num(railY)} H${num(margin + trackW)}"/>`);
    const cards = track.items.map((item) => {
      const st = itemState(item, env);
      const lines: Line[] = [
        ...wrap(item.title, cardW - 20, 12.5, { bold: true, maxLines: 2 }).map((t) => ({ text: t, cls: 'dg-title' as const })),
        ...(item.when ? [{ text: item.when, cls: 'dg-tech' as const }] : []),
        ...(item.summary ? wrap(item.summary, cardW - 20, 11.5, { maxLines: 4 }).map((t) => ({ text: t, cls: 'dg-sub' as const })) : []),
      ];
      return { item, st, lines, h: lines.reduce((s, l) => s + LINE_H[l.cls], 0) + 40 };
    });
    const cardH = Math.max(...cards.map((c) => c.h));
    alt.push(`<p><strong>${esc(track.title)}</strong></p>`, '<ul>');
    cards.forEach((c, i) => {
      const x = margin + i * (cardW + gap);
      const cx = x + cardW / 2;
      const href = c.item.ref ? env.refs.href(c.item.ref, env.page) : undefined;
      const info = c.item.ref ? env.refs.get(c.item.ref) : undefined;
      const inner: string[] = [];
      inner.push(`<title>${esc(`${c.item.title} · ${STATE_VI[c.st]}${info ? ` · tài liệu ${STATUS_VI[info.status] ?? info.status}` : ''}`)}</title>`);
      inner.push(`<circle class="dg-dot" cx="${num(cx)}" cy="${num(railY)}" r="7"/>`);
      inner.push(`<rect x="${num(x)}" y="${num(railY + 16)}" width="${cardW}" height="${num(cardH)}" rx="8"/>`);
      let ty = railY + 16 + 8;
      for (const l of c.lines) {
        ty += LINE_H[l.cls];
        inner.push(`<text class="${l.cls}" x="${num(x + 10)}" y="${num(ty - 4)}">${esc(l.text)}</text>`);
      }
      const chipW = textWidth(STATE_VI[c.st], 11, { bold: true }) + 18;
      const chipY = railY + 16 + cardH - 26;
      inner.push(`<rect class="dg-chip" x="${num(x + 10)}" y="${num(chipY)}" width="${num(chipW)}" height="18" rx="9"/>`);
      inner.push(`<text class="dg-chip-text" x="${num(x + 10 + chipW / 2)}" y="${num(chipY + 13)}" text-anchor="middle">${STATE_VI[c.st]}</text>`);
      const wrapped = href ? [`<a href="${esc(href)}">`, ...inner.map((l) => `  ${l}`), '</a>'] : inner;
      body.push(`<g class="dg-milestone" data-state="${c.st}">`, ...wrapped.map((l) => `  ${l}`), '</g>');
      alt.push(`  <li>${link(c.item.title, href)} — ${STATE_VI[c.st]}${c.item.when ? ` (${esc(c.item.when)})` : ''}${c.item.summary ? `: ${esc(c.item.summary)}` : ''}</li>`);
    });
    alt.push('</ul>');
    y = railY + 16 + cardH + 30;
  }
  const height = y - 30 + margin;
  svg.push(...svgOpen(view.title, width, height), ...body.map((l) => `  ${l}`), '</svg>');
  const legend =
    '<span class="dg-key" data-state="done">xong: tài liệu đã duyệt</span> <span class="dg-key" data-state="active">đang làm: tài liệu còn nháp</span> <span class="dg-key" data-state="planned">kế hoạch</span>';
  return figure(view, svg, alt, `${SRC_MODEL} · trạng thái lấy từ metadata tài liệu`, legend);
}

// ---------------------------------------------------------------- entry

export function renderView(model: ArchitectureModel, view: ModelView, env: DiagramEnv): string[] {
  switch (view.type) {
    case 'layered':
      return renderLayered(model, view, env);
    case 'modules':
      return renderModules(view, env);
    case 'events':
      return renderEvents(view, env);
    case 'trace':
      return renderTrace(view, env);
    case 'sequence':
      return renderSequence(model, view, env);
    case 'state':
      return renderState(view, env);
    case 'timeline':
      return renderTimeline(view, env);
  }
}
