/** Tiện ích SVG tất định: số làm tròn, ước lượng bề rộng chữ, ngắt dòng. Không phụ thuộc font thật. */

export function esc(text: string): string {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
}

export function num(n: number): string {
  const r = Math.round(n * 10) / 10;
  return Object.is(r, -0) ? '0' : String(r);
}

/** Bề rộng ước lượng (px) của chuỗi ở cỡ chữ `size`. Đủ chính xác để chừa chỗ, không dùng để căn pixel. */
export function textWidth(text: string, size = 13, opts: { bold?: boolean; mono?: boolean } = {}): number {
  if (opts.mono) return [...text].length * size * 0.6;
  let w = 0;
  for (const ch of text.normalize('NFC')) {
    if (ch === ' ') w += 0.28;
    else if (/[il.,:;'|!()[\]]/.test(ch)) w += 0.3;
    else if (/[mwMW]/.test(ch)) w += 0.84;
    else if (/[A-ZĐ0-9]/.test(ch) || /\p{Lu}/u.test(ch)) w += 0.64;
    else w += 0.54;
  }
  return w * size * (opts.bold ? 1.07 : 1);
}

/** Ngắt dòng tham lam theo bề rộng; cắt từ quá dài; giới hạn số dòng bằng dấu “…”. */
export function wrap(
  text: string,
  maxWidth: number,
  size = 13,
  opts: { bold?: boolean; mono?: boolean; maxLines?: number } = {},
): string[] {
  const words = text.replace(/\s+/g, ' ').trim().split(' ').filter(Boolean);
  const lines: string[] = [];
  let cur = '';
  const fits = (s: string) => textWidth(s, size, opts) <= maxWidth;
  for (let word of words) {
    while (!fits(word)) {
      let cut = word.length - 1;
      while (cut > 1 && !fits(word.slice(0, cut))) cut--;
      if (cur) {
        lines.push(cur);
        cur = '';
      }
      lines.push(word.slice(0, cut));
      word = word.slice(cut);
    }
    const next = cur ? `${cur} ${word}` : word;
    if (fits(next)) cur = next;
    else {
      if (cur) lines.push(cur);
      cur = word;
    }
  }
  if (cur) lines.push(cur);
  const max = opts.maxLines ?? Infinity;
  if (lines.length > max) {
    const kept = lines.slice(0, max);
    let last = kept[max - 1]!;
    while (last.length > 1 && !fits(`${last}…`)) last = last.slice(0, -1);
    kept[max - 1] = `${last.trimEnd()}…`;
    return kept;
  }
  return lines;
}

/** Bỏ tiền tố “ID · ” hoặc “ID” dính liền ở đầu tiêu đề entity. */
export function shortTitle(id: string, title: string): string {
  let t = title.replace(/\s+/g, ' ').trim();
  if (t.startsWith(id)) t = t.slice(id.length);
  t = t.replace(/^\s*(\([^)]*\))?\s*[·:\-–—]?\s*/, '');
  return t || id;
}

export interface Pt {
  x: number;
  y: number;
}

/** Đường đi qua các điểm, mỗi đoạn là cubic có tiếp tuyến theo trục `axis` ở hai đầu. */
export function smoothPath(points: Pt[], axis: 'v' | 'h'): string {
  if (points.length === 0) return '';
  const p0 = points[0]!;
  let d = `M${num(p0.x)} ${num(p0.y)}`;
  for (let i = 1; i < points.length; i++) {
    const p = points[i - 1]!;
    const q = points[i]!;
    if ((axis === 'v' && p.x === q.x) || (axis === 'h' && p.y === q.y)) {
      d += ` L${num(q.x)} ${num(q.y)}`;
    } else if (axis === 'v') {
      const my = (p.y + q.y) / 2;
      d += ` C${num(p.x)} ${num(my)} ${num(q.x)} ${num(my)} ${num(q.x)} ${num(q.y)}`;
    } else {
      const mx = (p.x + q.x) / 2;
      d += ` C${num(mx)} ${num(p.y)} ${num(mx)} ${num(q.y)} ${num(q.x)} ${num(q.y)}`;
    }
  }
  return d;
}

/** Tam giác mũi tên có đỉnh tại `tip`, hướng theo vector (dx, dy). */
export function arrowHead(tip: Pt, dx: number, dy: number, size = 7): string {
  const len = Math.hypot(dx, dy) || 1;
  const ux = dx / len;
  const uy = dy / len;
  const bx = tip.x - ux * size;
  const by = tip.y - uy * size;
  const px = -uy * size * 0.55;
  const py = ux * size * 0.55;
  return `${num(tip.x)},${num(tip.y)} ${num(bx + px)},${num(by + py)} ${num(bx - px)},${num(by - py)}`;
}

/** Nhãn cạnh: nền + chữ, căn giữa tại (x, y). */
export function edgeLabel(x0: number, y: number, text: string, href?: string, side: -1 | 0 | 1 = 0): string[] {
  const lines = wrap(text, 170, 11.5, { maxLines: 2 });
  const w = Math.max(...lines.map((l) => textWidth(l, 11.5))) + 10;
  const x = x0 + side * (w / 2 + 6);
  const h = lines.length * 14 + 4;
  const out = [`<rect class="dg-label-bg" x="${num(x - w / 2)}" y="${num(y - h / 2)}" width="${num(w)}" height="${num(h)}" rx="3"/>`];
  lines.forEach((l, i) => {
    out.push(`<text class="dg-label" x="${num(x)}" y="${num(y - h / 2 + 13 + i * 14)}" text-anchor="middle">${esc(l)}</text>`);
  });
  return href ? [`<a href="${esc(href)}">`, ...out.map((l) => `  ${l}`), '</a>'] : out;
}
