/**
 * Đọc mã Rust ở mức vừa đủ cho kiểm tra kiến trúc: bỏ chú thích, chuỗi và mã
 * test, rồi lấy tham chiếu giữa các module cấp một và độ dài hàm.
 */

const IDENT = /[A-Za-z0-9_]/;

/**
 * Thay chú thích và nội dung chuỗi bằng khoảng trắng, giữ nguyên vị trí và số dòng.
 * `keepStrings` để lại nội dung chuỗi, dùng khi cần đọc câu SQL.
 */
export function stripRust(source: string, keepStrings = false): string {
  const out = source.split("");
  const blank = (from: number, to: number) => {
    for (let k = from; k < to && k < out.length; k++) if (out[k] !== "\n") out[k] = " ";
  };
  let i = 0;
  while (i < source.length) {
    const c = source[i];
    const next = source[i + 1];
    if (c === "/" && next === "/") {
      let end = source.indexOf("\n", i);
      if (end < 0) end = source.length;
      blank(i, end);
      i = end;
    } else if (c === "/" && next === "*") {
      let depth = 1;
      let j = i + 2;
      while (j < source.length && depth > 0) {
        if (source.startsWith("/*", j)) {
          depth++;
          j += 2;
        } else if (source.startsWith("*/", j)) {
          depth--;
          j += 2;
        } else j++;
      }
      blank(i, j);
      i = j;
    } else if (c === '"') {
      let j = i + 1;
      while (j < source.length && source[j] !== '"') j += source[j] === "\\" ? 2 : 1;
      if (!keepStrings) blank(i + 1, j);
      i = j + 1;
    } else if (
      (c === "r" || ((c === "b" || c === "c") && next === "r")) &&
      !IDENT.test(source[i - 1] ?? " ")
    ) {
      const open = /^[bc]?r(#*)"/.exec(source.slice(i, i + 40));
      if (!open) {
        i++;
        continue;
      }
      const from = i + open[0].length;
      const close = `"${open[1]}`;
      let end = source.indexOf(close, from);
      if (end < 0) end = source.length;
      if (!keepStrings) blank(from, end);
      i = end + close.length;
    } else if (c === "'") {
      // Ký tự như 'a', '\n', '\u{1F}'; nếu không khớp thì là lifetime.
      const char = /^'(?:\\(?:u\{[0-9A-Fa-f_]+\}|x[0-9A-Fa-f]{2}|.)|[^'\\])'/su.exec(source.slice(i, i + 16));
      if (char) {
        blank(i + 1, i + char[0].length - 1);
        i += char[0].length;
      } else i++;
    } else i++;
  }
  return out.join("");
}

/** Vị trí ngay sau dấu ngoặc nhọn đóng khớp với `{` tại `open`. */
function closeBrace(text: string, open: number): number {
  let depth = 0;
  for (let i = open; i < text.length; i++) {
    if (text[i] === "{") depth++;
    else if (text[i] === "}" && --depth === 0) return i + 1;
  }
  return text.length;
}

/**
 * Xóa các mục `#[cfg(test)]`.
 * `parallel` là bản khác của cùng mã (cùng vị trí), được xóa ở đúng những chỗ đó.
 */
export function stripTests(stripped: string, parallel = ""): { text: string; parallel: string } {
  let text = stripped;
  const attribute = /#\[cfg\((?:test|all\(test\b[^\]]*)\)?\)?\]/g;
  for (let m = attribute.exec(text); m; m = attribute.exec(text)) {
    let at = m.index + m[0].length;
    for (;;) {
      const skipped = /^\s*(?:#\[[^\]]*\])?/.exec(text.slice(at))?.[0].length ?? 0;
      if (skipped === 0) break;
      at += skipped;
    }
    const item = text.slice(at);
    const isUse = /^(?:pub(?:\([^)]*\))?\s+)?use\b/.test(item);
    const semicolon = text.indexOf(";", at);
    const brace = text.indexOf("{", at);
    let end = text.length;
    if (semicolon >= 0 && (isUse || brace < 0 || semicolon < brace)) end = semicolon + 1;
    else if (brace >= 0) end = closeBrace(text, brace);
    const from = m.index;
    const cut = (whole: string) => whole.slice(0, from) + whole.slice(from, end).replace(/[^\n]/g, " ") + whole.slice(end);
    text = cut(text);
    parallel = cut(parallel);
  }
  return { text, parallel };
}

/** `src/a/b.rs` → `["a","b"]`; `lib.rs`, `main.rs`, `mod.rs` không thêm đoạn. */
export function modulePath(relative: string): string[] {
  const parts = relative.replace(/\.rs$/, "").split("/");
  if (["mod", "lib", "main"].includes(parts.at(-1) ?? "")) parts.pop();
  return parts;
}

/** Đi từ gốc thư viện và chương trình chính qua các khai báo module sản phẩm. */
export async function productSources(read: (relative: string) => Promise<string | undefined>) {
  const live = new Map<string, { text: string; parallel: string }>();
  const visited = new Set<string>();
  const pending = ["lib.rs", "main.rs"];
  for (const relative of pending) {
    if (visited.has(relative)) continue;
    visited.add(relative);
    const raw = await read(relative);
    if (raw === undefined) continue;
    const source = stripTests(stripRust(raw), stripRust(raw, true));
    live.set(relative, source);
    const directory = modulePath(relative);
    // API v4 declares one Rust module for each entry in namespaces!.
    for (const block of source.text.matchAll(/\bnamespaces!\s*\{([^{}]*)\}/g)) {
      for (const entry of block[1]!.matchAll(/(?:^|;)\s*(\w+)\s*:/g)) {
        const base = [...directory, entry[1]].join("/");
        pending.push(`${base}.rs`, `${base}/mod.rs`);
      }
    }
    const inline: { name: string; close: number }[] = [];
    for (const mod of source.text.matchAll(/\bmod\s+(?:r#)?(\w+)\s*([;{])/g)) {
      while (inline.length && inline.at(-1)!.close <= mod.index) inline.pop();
      const name = mod[1]!;
      if (mod[2] === "{") {
        inline.push({ name, close: closeBrace(source.text, mod.index + mod[0].length - 1) });
      } else {
        const base = [...directory, ...inline.map((parent) => parent.name), name].join("/");
        pending.push(`${base}.rs`, `${base}/mod.rs`);
      }
    }
  }
  return live;
}

/** Các đoạn đầu sau `crate::`, kể cả nhóm `crate::{a::b, c}`. */
function headSegments(text: string, at: number): string[] {
  const rest = text.slice(at);
  const single = /^\s*(?:r#)?([A-Za-z_]\w*)/.exec(rest);
  if (single?.[1]) return [single[1]];
  const open = /^\s*\{/.exec(rest);
  if (!open) return [];
  const heads: string[] = [];
  let depth = 0;
  let expecting = false;
  for (let i = open[0].length - 1; i < rest.length; i++) {
    const c = rest[i] ?? "";
    if (c === "{") {
      depth++;
      expecting = depth === 1;
    } else if (c === "}") {
      if (--depth === 0) break;
    } else if (c === "," && depth === 1) expecting = true;
    else if (expecting && /[A-Za-z_]/.test(c)) {
      const name = /^\w+/.exec(rest.slice(i))?.[0] ?? "";
      heads.push(name);
      expecting = false;
      i += name.length - 1;
    }
  }
  return heads;
}

export interface Reference {
  name: string;
  line: number;
}

/** Tên cấp gốc của crate mà tệp nhắc tới qua `crate::` hoặc chuỗi `super::`. */
export function rootReferences(text: string, path: string[]): Reference[] {
  const inline = [...text.matchAll(/\bmod\s+\w+\s*\{/g)].map((m) => {
    const open = m.index + m[0].length - 1;
    return { open, close: closeBrace(text, open) };
  });
  const found: Reference[] = [];
  const lineOf = (index: number) => text.slice(0, index).split("\n").length;
  for (const m of text.matchAll(/(?<![\w:])(crate|super(?:\s*::\s*super)*)\s*::/g)) {
    if (m[1] !== "crate") {
      const up = m[1]?.match(/super/g)?.length ?? 0;
      const depth = path.length + inline.filter((r) => r.open < m.index && m.index < r.close).length;
      if (depth - up !== 0) continue;
    }
    for (const name of headSegments(text, m.index + m[0].length)) found.push({ name, line: lineOf(m.index) });
  }
  return found;
}

/** `pub use module::{A, B as C};` ở gốc crate → A, C thuộc `module`. */
export function rootReexports(root: string, modules: Set<string>): Map<string, string> {
  const owner = new Map<string, string>();
  for (const m of root.matchAll(/\buse\s+(?:crate::|self::)?(\w+)\s*::([^;]+);/g)) {
    const [, module, tail] = m;
    if (!module || !tail || !modules.has(module)) continue;
    for (const leaf of tail.matchAll(/(\w+)\s*(?:\bas\s+(\w+)\s*)?(?=[,}]|$)/g)) {
      const name = leaf[2] ?? leaf[1];
      if (name && !modules.has(name)) owner.set(name, module);
    }
  }
  return owner;
}

export interface FunctionSize {
  name: string;
  line: number;
  lines: number;
}

export function functionSizes(text: string): FunctionSize[] {
  const sizes: FunctionSize[] = [];
  for (const m of text.matchAll(/\bfn\s+(\w+)/g)) {
    const brace = text.indexOf("{", m.index);
    const semicolon = text.slice(m.index).search(/;(?![^[]*\])/);
    if (brace < 0 || (semicolon >= 0 && m.index + semicolon < brace)) continue;
    const line = text.slice(0, m.index).split("\n").length;
    const last = text.slice(0, closeBrace(text, brace)).split("\n").length;
    sizes.push({ name: m[1] ?? "", line, lines: last - line + 1 });
  }
  return sizes;
}
