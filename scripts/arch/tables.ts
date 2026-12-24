/**
 * Mỗi bảng SQLite chỉ có một crate ghi: crate tạo bảng. Nơi khác muốn đổi dữ
 * liệu thì gọi hàm của crate đó; đọc thì không bị giới hạn.
 */

export interface SqlSource {
  crate: string;
  path: string;
  /** Mã đã bỏ chú thích và test nhưng còn giữ nội dung chuỗi. */
  text: string;
}

interface Use {
  table: string;
  line: number;
}

/** Khoảng trắng trong chuỗi SQL, gồm cả dấu `\` nối dòng của Rust. */
const GAP = String.raw`[\s\\]+`;
const NAME = String.raw`["\x60]?([a-z_]\w*|\{\w*\})`;
const CREATE = new RegExp(`\\bCREATE${GAP}(?:VIRTUAL${GAP})?TABLE${GAP}(?:IF${GAP}NOT${GAP}EXISTS${GAP})?${NAME}`, "g");
const WRITE = new RegExp(
  `\\b(?:INSERT${GAP}(?:OR${GAP}[A-Z]+${GAP})?INTO|REPLACE${GAP}INTO|UPDATE(?:${GAP}OR${GAP}[A-Z]+)?|DELETE${GAP}FROM)${GAP}${NAME}`,
  "g",
);

const uses = (text: string, pattern: RegExp): Use[] =>
  [...text.matchAll(pattern)].map((m) => ({ table: m[1] ?? "", line: text.slice(0, m.index).split("\n").length }));

export function checkTables(sources: SqlSource[]): string[] {
  const errors: string[] = [];
  const owner = new Map<string, { crate: string; place: string }>();
  for (const { crate, path, text } of sources)
    for (const { table, line } of uses(text, CREATE)) {
      const known = owner.get(table);
      if (known && known.crate !== crate)
        errors.push(`bảng ${table} được tạo ở cả ${known.crate} và ${crate} (${path}:${line})`);
      else if (!known) owner.set(table, { crate, place: `${path}:${line}` });
    }
  for (const { crate, path, text } of sources)
    for (const { table, line } of uses(text, WRITE)) {
      const known = owner.get(table);
      if (table.startsWith("{")) errors.push(`${path}:${line} ghi vào bảng có tên ghép lúc chạy; viết thẳng tên bảng để kiểm được`);
      else if (!known) errors.push(`${path}:${line} ghi bảng ${table} nhưng không crate nào tạo bảng này`);
      else if (known.crate !== crate)
        errors.push(`${path}:${line} (${crate}) ghi bảng ${table} của ${known.crate}; hãy gọi hàm của crate đó`);
    }
  return errors;
}
