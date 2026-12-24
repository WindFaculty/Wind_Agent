import { join } from "node:path";
import { violations } from "./layers";

/** Longer files are named, not refused. */
const LONG = 300;

const src = join(import.meta.dir, "..", "src");
const files = await Promise.all(
  [...new Bun.Glob("**/*.{ts,tsx,css}").scanSync(src)].map(async (name) => ({
    path: name.replaceAll("\\", "/"),
    text: await Bun.file(join(src, name)).text(),
  })),
);

for (const { path, text } of files) {
  const lines = text.split("\n").length;
  if (lines > LONG) console.warn(`Cảnh báo: ${path} dài ${lines} dòng`);
}

const found = violations(files.filter(({ path }) => !path.endsWith(".css")));
for (const line of found) console.error(line);
if (found.length > 0) process.exit(1);
console.log(`Luật tầng: ${files.length} tệp, không có vi phạm`);
