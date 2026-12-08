// Evidence for D1-D3: sizes, eval/new Function matches, style-injection counts.
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";

const dist = join(import.meta.dir, "dist");
const files = (readdirSync(dist, { recursive: true }) as string[])
  .map((name) => join(dist, name))
  .filter((path) => statSync(path).isFile());

const bytes = (path: string) => statSync(path).size;
const group = (name: string) => relative(dist, name).replace(/\\/g, "/");

const js = files.filter((path) => path.endsWith(".js"));
const css = files.filter((path) => path.endsWith(".css"));
const fonts = files.filter((path) => /\.(ttf|woff2?)$/.test(path));
const html = files.filter((path) => path.endsWith(".html"));
const total = (list: string[]) => list.reduce((sum, path) => sum + bytes(path), 0);
const kb = (value: number) => `${(value / 1024).toFixed(1)} KB`;

console.log(`files: ${files.length}`);
console.log(`JS: ${js.length} files, ${kb(total(js))}`);
console.log(`CSS: ${css.length} files, ${kb(total(css))}`);
console.log(`fonts: ${fonts.length} files, ${kb(total(fonts))}`);
console.log(`html: ${html.map((path) => `${group(path)} ${kb(bytes(path))}`).join(", ")}`);

const largest = [...js].sort((a, b) => bytes(b) - bytes(a))[0];
console.log(`largest JS chunk: ${group(largest)} ${kb(bytes(largest))}`);
console.log("\nJS files:");
for (const path of [...js].sort((a, b) => bytes(b) - bytes(a))) {
  console.log(`  ${kb(bytes(path)).padStart(10)}  ${group(path)}`);
}

const patterns: Record<string, RegExp> = {
  "eval(": /\beval\s*\(/g,
  "new Function": /new Function\b/g,
  "createElement(`style`)": /createElement\(\s*[`"']style[`"']\s*\)/g,
  "insertRule(": /insertRule\s*\(/g,
  "cssText": /cssText/g,
  "setAttribute(`style`, ...)": /setAttribute\(\s*[`"']style[`"']\s*,/g,
  "new CSSStyleSheet": /new CSSStyleSheet\b/g,
  adoptedStyleSheets: /adoptedStyleSheets/g,
  "type=`text/css`": /\.type\s*=\s*[`"']text\/css[`"']/g,
  "blob: URL": /blob:/g,
};

for (const [label, pattern] of Object.entries(patterns)) {
  console.log(`\n== ${label} ==`);
  let sum = 0;
  for (const path of js) {
    const count = (readFileSync(path, "utf8").match(pattern) ?? []).length;
    if (count) {
      sum += count;
      console.log(`  ${String(count).padStart(4)}  ${group(path)}`);
    }
  }
  console.log(`  total: ${sum}`);
}
