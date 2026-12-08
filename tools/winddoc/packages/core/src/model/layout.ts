/**
 * Bố cục tất định cho sơ đồ nút–cạnh.
 * - layoutLayered: theo hàng từ trên xuống (Sugiyama rút gọn): cạnh vượt nhiều hàng đi qua nút giả,
 *   thứ tự trong hàng giữ theo tác giả (keepOrder) hoặc tính bằng barycenter.
 * - layoutColumns: theo cột từ trái sang phải, chỉ nối hai cột kề nhau.
 * Cùng đầu vào luôn cho cùng tọa độ: mọi phép sắp xếp đều có khóa phụ ổn định.
 */
import type { Pt } from './svg.js';

export interface BoxSize {
  w: number;
  h: number;
}

export interface Placed {
  key: string;
  x: number;
  y: number;
  w: number;
  h: number;
  row: number;
  dummy: boolean;
}

export interface EdgeIn {
  id: number;
  from: string;
  to: string;
}

export interface RoutedEdge {
  id: number;
  points: Pt[];
  axis: 'v' | 'h';
  /** Đường cong bậc hai thay cho `points` (cạnh cùng hàng không kề nhau). */
  quad?: { start: Pt; control: Pt; end: Pt };
  tip: Pt;
  dir: Pt;
  labelAt: Pt;
}

export interface LayoutResult {
  nodes: Map<string, Placed>;
  rows: { top: number; bottom: number }[];
  width: number;
  height: number;
  edges: Map<number, RoutedEdge>;
}

const ARROW_GAP = 6;

/** Điểm trên đoạn cubic có tiếp tuyến dọc ở hai đầu (như smoothPath), tại tham số s. */
function onVerticalCubic(p: Pt, q: Pt, s: number): Pt {
  const ease = 3 * s * s - 2 * s * s * s;
  const a = (1 - s) ** 3 + 1.5 * s * (1 - s);
  const b = s ** 3 + 1.5 * s * (1 - s);
  return { x: p.x + (q.x - p.x) * ease, y: p.y * a + q.y * b };
}

function stableSortBy<T>(items: T[], key: (t: T, i: number) => number): T[] {
  return items
    .map((t, i) => ({ t, i, k: key(t, i) }))
    .sort((a, b) => a.k - b.k || a.i - b.i)
    .map((x) => x.t);
}

function spreadPorts(
  ports: Map<string, { id: number; other: number }[]>,
  nodes: Map<string, Placed>,
  along: 'x' | 'y',
): Map<string, number> {
  const out = new Map<string, number>();
  for (const [slot, list] of ports) {
    const key = slot.slice(0, slot.lastIndexOf('|'));
    const n = nodes.get(key)!;
    const sorted = [...list].sort((a, b) => a.other - b.other || a.id - b.id);
    const span = along === 'x' ? n.w : n.h;
    const center = along === 'x' ? n.x + n.w / 2 : n.y + n.h / 2;
    const step = sorted.length > 1 ? Math.min(along === 'x' ? 26 : 14, (span * 0.7) / (sorted.length - 1)) : 0;
    sorted.forEach((p, i) => out.set(`${slot}|${p.id}`, center + (i - (sorted.length - 1) / 2) * step));
  }
  return out;
}

function shorten(points: Pt[], by: number): Pt[] {
  const out = points.map((p) => ({ ...p }));
  const last = out[out.length - 1]!;
  const prev = out[out.length - 2]!;
  const dx = last.x - prev.x;
  const dy = last.y - prev.y;
  const len = Math.hypot(dx, dy) || 1;
  // Chỉ lùi theo trục chính để giữ tiếp tuyến thẳng ở đầu mũi tên.
  if (Math.abs(dy) >= Math.abs(dx)) last.y -= Math.sign(dy) * Math.min(by, len / 2);
  else last.x -= Math.sign(dx) * Math.min(by, len / 2);
  return out;
}

export function layoutLayered(
  rowsIn: string[][],
  sizes: Map<string, BoxSize>,
  edges: EdgeIn[],
  opts: { keepOrder: boolean; colGap?: number; rowGap?: number; margin?: number; rowTopPad?: number[] },
): LayoutResult {
  const colGap = opts.colGap ?? 36;
  const rowGap = opts.rowGap ?? 64;
  const margin = opts.margin ?? 20;
  const rowOf = new Map<string, number>();
  rowsIn.forEach((r, i) => r.forEach((k) => rowOf.set(k, i)));
  const rows = rowsIn.map((r) => [...r]);
  const dummies = new Set<string>();
  const chains = new Map<number, string[]>();
  const upN = new Map<string, string[]>();
  const downN = new Map<string, string[]>();
  const link = (u: string, v: string) => {
    downN.set(u, [...(downN.get(u) ?? []), v]);
    upN.set(v, [...(upN.get(v) ?? []), u]);
  };

  const vertical = edges.filter((e) => {
    const a = rowOf.get(e.from);
    const b = rowOf.get(e.to);
    return a !== undefined && b !== undefined && a !== b;
  });
  for (const e of vertical) {
    const a = rowOf.get(e.from)!;
    const b = rowOf.get(e.to)!;
    const upper = a < b ? e.from : e.to;
    const lower = a < b ? e.to : e.from;
    const lo = Math.min(a, b);
    const hi = Math.max(a, b);
    const chain: string[] = [];
    for (let r = lo + 1; r < hi; r++) {
      const key = `~${e.id}~${r}`;
      dummies.add(key);
      rowOf.set(key, r);
      chain.push(key);
    }
    chains.set(e.id, chain);
    const seq = [upper, ...chain, lower];
    for (let i = 1; i < seq.length; i++) link(seq[i - 1]!, seq[i]!);
  }

  const sizeOf = (k: string): BoxSize => (dummies.has(k) ? { w: 12, h: 0 } : (sizes.get(k) ?? { w: 120, h: 40 }));
  const gapBetween = (a: string, b: string) => (dummies.has(a) || dummies.has(b) ? 14 : colGap);
  const rowWidth = (row: string[]) =>
    row.reduce((s, k, i) => s + sizeOf(k).w + (i > 0 ? gapBetween(row[i - 1]!, k) : 0), 0);
  const centersOf = (row: string[]): Map<string, number> => {
    const m = new Map<string, number>();
    let x = -rowWidth(row) / 2;
    row.forEach((k, i) => {
      if (i > 0) x += gapBetween(row[i - 1]!, k);
      m.set(k, x + sizeOf(k).w / 2);
      x += sizeOf(k).w;
    });
    return m;
  };

  const rowDummies = (r: number) => [...dummies].filter((d) => rowOf.get(d) === r).sort();

  if (opts.keepOrder) {
    let prevCenters = new Map<string, number>();
    for (let r = 0; r < rows.length; r++) {
      const real = rows[r]!;
      const provisional = centersOf(real);
      const ds = rowDummies(r)
        .map((d) => ({ d, want: (upN.get(d) ?? []).map((u) => prevCenters.get(u) ?? 0)[0] ?? 0 }))
        .sort((a, b) => a.want - b.want || (a.d < b.d ? -1 : 1));
      const merged = [...real];
      for (const { d, want } of ds) {
        let idx = merged.length;
        for (let i = 0; i < merged.length; i++) {
          const c = dummies.has(merged[i]!) ? Infinity : (provisional.get(merged[i]!) ?? 0);
          if (want < c) {
            idx = i;
            break;
          }
        }
        merged.splice(idx, 0, d);
      }
      rows[r] = merged;
      prevCenters = centersOf(merged);
    }
  } else {
    for (let r = 0; r < rows.length; r++) {
      rows[r] = [...rows[r]!.sort(), ...rowDummies(r)];
    }
    const indexIn = (row: string[]) => new Map(row.map((k, i) => [k, i]));
    for (let pass = 0; pass < 6; pass++) {
      if (pass % 2 === 0) {
        for (let r = 1; r < rows.length; r++) {
          const idx = indexIn(rows[r - 1]!);
          rows[r] = stableSortBy(rows[r]!, (k, i) => {
            const ns = (upN.get(k) ?? []).map((u) => idx.get(u)).filter((v): v is number => v !== undefined);
            return ns.length ? ns.reduce((a, b) => a + b, 0) / ns.length : i;
          });
        }
      } else {
        for (let r = rows.length - 2; r >= 0; r--) {
          const idx = indexIn(rows[r + 1]!);
          rows[r] = stableSortBy(rows[r]!, (k, i) => {
            const ns = (downN.get(k) ?? []).map((u) => idx.get(u)).filter((v): v is number => v !== undefined);
            return ns.length ? ns.reduce((a, b) => a + b, 0) / ns.length : i;
          });
        }
      }
    }
  }

  // Tọa độ: mỗi hàng căn giữa quanh 0, sau đó dời cả sơ đồ vào lề.
  const nodes = new Map<string, Placed>();
  const rowBands: { top: number; bottom: number }[] = [];
  let y = margin;
  rows.forEach((row, r) => {
    const top = y + (opts.rowTopPad?.[r] ?? 0);
    const rowH = Math.max(0, ...row.filter((k) => !dummies.has(k)).map((k) => sizeOf(k).h));
    const centers = centersOf(row);
    for (const k of row) {
      const s = sizeOf(k);
      const cx = centers.get(k)!;
      nodes.set(k, { key: k, x: cx - s.w / 2, y: top + (rowH - s.h) / 2, w: s.w, h: s.h, row: r, dummy: dummies.has(k) });
    }
    rowBands.push({ top, bottom: top + rowH });
    y = top + rowH + rowGap;
  });
  const all = [...nodes.values()];
  const minX = Math.min(...all.map((n) => n.x));
  const maxX = Math.max(...all.map((n) => n.x + n.w));
  for (const n of all) n.x += margin - minX;
  const width = maxX - minX + 2 * margin;
  const height = (rowBands[rowBands.length - 1]?.bottom ?? 0) + margin;

  // Cổng nối: rải đều các cạnh trên cạnh trên/dưới của nút, theo hoành độ đầu bên kia.
  const ports = new Map<string, { id: number; other: number }[]>();
  const addPort = (key: string, side: string, id: number, other: number) => {
    const slot = `${key}|${side}`;
    ports.set(slot, [...(ports.get(slot) ?? []), { id, other }]);
  };
  const cx = (k: string) => nodes.get(k)!.x + nodes.get(k)!.w / 2;
  for (const e of vertical) {
    const down = rowOf.get(e.from)! < rowOf.get(e.to)!;
    const upper = down ? e.from : e.to;
    const lower = down ? e.to : e.from;
    const chain = chains.get(e.id)!;
    addPort(upper, 'b', e.id, cx(chain[0] ?? lower));
    addPort(lower, 't', e.id, cx(chain[chain.length - 1] ?? upper));
  }
  const portX = spreadPorts(ports, nodes, 'x');

  const routed = new Map<number, RoutedEdge>();
  for (const e of vertical) {
    const down = rowOf.get(e.from)! < rowOf.get(e.to)!;
    const upper = down ? e.from : e.to;
    const lower = down ? e.to : e.from;
    const u = nodes.get(upper)!;
    const l = nodes.get(lower)!;
    const pts: Pt[] = [{ x: portX.get(`${upper}|b|${e.id}`)!, y: u.y + u.h }];
    for (const d of chains.get(e.id)!) {
      const band = rowBands[rowOf.get(d)!]!;
      const dx = nodes.get(d)!.x + 6;
      pts.push({ x: dx, y: band.top }, { x: dx, y: band.bottom });
    }
    pts.push({ x: portX.get(`${lower}|t|${e.id}`)!, y: l.y });
    const ordered = down ? pts : [...pts].reverse();
    const tip = ordered[ordered.length - 1]!;
    routed.set(e.id, {
      id: e.id,
      points: shorten(ordered, ARROW_GAP),
      axis: 'v',
      tip,
      dir: { x: 0, y: down ? 1 : -1 },
      labelAt: onVerticalCubic(ordered[0]!, ordered[1]!, 0.66),
    });
  }

  for (const e of edges) {
    const a = nodes.get(e.from);
    const b = nodes.get(e.to);
    if (!a || !b || a.row !== b.row) continue;
    const row = rows[a.row]!.filter((k) => !dummies.has(k));
    const adjacent = Math.abs(row.indexOf(e.from) - row.indexOf(e.to)) === 1;
    const cy = a.y + a.h / 2;
    if (adjacent) {
      const leftToRight = a.x < b.x;
      const start = { x: leftToRight ? a.x + a.w : a.x, y: cy };
      const tip = { x: leftToRight ? b.x : b.x + b.w, y: cy };
      routed.set(e.id, {
        id: e.id,
        points: shorten([start, tip], ARROW_GAP),
        axis: 'h',
        tip,
        dir: { x: leftToRight ? 1 : -1, y: 0 },
        labelAt: { x: (start.x + tip.x) / 2, y: cy - 14 },
      });
    } else {
      const start = { x: a.x + a.w / 2, y: a.y };
      const tip = { x: b.x + b.w / 2, y: b.y };
      const control = { x: (start.x + tip.x) / 2, y: Math.min(a.y, b.y) - 44 };
      routed.set(e.id, {
        id: e.id,
        points: [start, tip],
        axis: 'v',
        quad: { start, control, end: { x: tip.x, y: tip.y - 2 } },
        tip,
        dir: { x: tip.x - control.x, y: tip.y - control.y },
        labelAt: { x: control.x, y: (start.y + control.y * 2 + tip.y) / 4 },
      });
    }
  }

  for (const k of dummies) nodes.delete(k);
  return { nodes, rows: rowBands, width, height, edges: routed };
}

export interface ColumnsResult {
  nodes: Map<string, Placed>;
  columns: { x: number; w: number; title: string }[];
  width: number;
  height: number;
  edges: Map<number, RoutedEdge>;
}

export function layoutColumns(
  cols: { title: string; keys: string[]; fixed?: boolean }[],
  sizes: Map<string, BoxSize>,
  edges: EdgeIn[],
  opts: { colGap?: number; rowGap?: number; margin?: number; headerH?: number } = {},
): ColumnsResult {
  const colGap = opts.colGap ?? 110;
  const rowGap = opts.rowGap ?? 10;
  const margin = opts.margin ?? 20;
  const headerH = opts.headerH ?? 26;
  const colOf = new Map<string, number>();
  cols.forEach((c, i) => c.keys.forEach((k) => colOf.set(k, i)));
  const usable = edges.filter((e) => {
    const a = colOf.get(e.from);
    const b = colOf.get(e.to);
    return a !== undefined && b !== undefined && Math.abs(a - b) === 1;
  });
  const leftN = new Map<string, string[]>();
  const rightN = new Map<string, string[]>();
  for (const e of usable) {
    const [l, r] = colOf.get(e.from)! < colOf.get(e.to)! ? [e.from, e.to] : [e.to, e.from];
    rightN.set(l, [...(rightN.get(l) ?? []), r]);
    leftN.set(r, [...(leftN.get(r) ?? []), l]);
  }
  const order = cols.map((c) => [...c.keys]);
  const indexIn = (list: string[]) => new Map(list.map((k, i) => [k, i]));
  for (let pass = 0; pass < 6; pass++) {
    const forward = pass % 2 === 0;
    const seq = forward ? order.map((_, i) => i) : order.map((_, i) => order.length - 1 - i);
    for (const c of seq) {
      if (cols[c]!.fixed) continue;
      const neighbourCol = forward ? c - 1 : c + 1;
      if (neighbourCol < 0 || neighbourCol >= order.length) continue;
      const idx = indexIn(order[neighbourCol]!);
      const nmap = forward ? leftN : rightN;
      order[c] = stableSortBy(order[c]!, (k, i) => {
        const ns = (nmap.get(k) ?? []).map((u) => idx.get(u)).filter((v): v is number => v !== undefined);
        return ns.length ? ns.reduce((a, b) => a + b, 0) / ns.length : i;
      });
    }
  }

  const sizeOf = (k: string) => sizes.get(k) ?? { w: 140, h: 36 };
  const colW = order.map((list) => Math.max(60, ...list.map((k) => sizeOf(k).w)));
  const colH = order.map((list) => list.reduce((s, k, i) => s + sizeOf(k).h + (i > 0 ? rowGap : 0), 0));
  const maxH = Math.max(0, ...colH);
  const nodes = new Map<string, Placed>();
  const columns: ColumnsResult['columns'] = [];
  let x = margin;
  order.forEach((list, c) => {
    let y = margin + headerH + (maxH - colH[c]!) / 2;
    for (const k of list) {
      const s = sizeOf(k);
      nodes.set(k, { key: k, x: x + (colW[c]! - s.w) / 2, y, w: s.w, h: s.h, row: c, dummy: false });
      y += s.h + rowGap;
    }
    columns.push({ x, w: colW[c]!, title: cols[c]!.title });
    x += colW[c]! + colGap;
  });
  const width = x - colGap + margin;
  const height = margin + headerH + maxH + margin;

  const ports = new Map<string, { id: number; other: number }[]>();
  const cy = (k: string) => nodes.get(k)!.y + nodes.get(k)!.h / 2;
  for (const e of usable) {
    const [l, r] = colOf.get(e.from)! < colOf.get(e.to)! ? [e.from, e.to] : [e.to, e.from];
    for (const [key, side, other] of [
      [l, 'r', cy(r)],
      [r, 'l', cy(l)],
    ] as const) {
      const slot = `${key}|${side}`;
      ports.set(slot, [...(ports.get(slot) ?? []), { id: e.id, other }]);
    }
  }
  const portY = spreadPorts(ports, nodes, 'y');
  const routed = new Map<number, RoutedEdge>();
  for (const e of usable) {
    const forward = colOf.get(e.from)! < colOf.get(e.to)!;
    const [l, r] = forward ? [e.from, e.to] : [e.to, e.from];
    const ln = nodes.get(l)!;
    const rn = nodes.get(r)!;
    const a = { x: ln.x + ln.w, y: portY.get(`${l}|r|${e.id}`)! };
    const b = { x: rn.x, y: portY.get(`${r}|l|${e.id}`)! };
    const ordered = forward ? [a, b] : [b, a];
    routed.set(e.id, {
      id: e.id,
      points: shorten(ordered, ARROW_GAP),
      axis: 'h',
      tip: ordered[1]!,
      dir: { x: forward ? 1 : -1, y: 0 },
      labelAt: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 },
    });
  }
  return { nodes, columns, width, height, edges: routed };
}
