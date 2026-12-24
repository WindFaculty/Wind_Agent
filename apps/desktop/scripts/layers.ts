/**
 * Import rules of the UI. A layer sees only the layers below it, a slice never
 * sees another slice of its layer, and a slice is entered through its index.
 */
export const LAYERS = ["shared", "entities", "features", "pages", "app"] as const;
type Layer = (typeof LAYERS)[number];

/** Packages that only one folder may import. */
const DOORS: Readonly<Record<string, string>> = {
  "@windagent/api-client": "shared/api/",
  "@tauri-apps/": "shared/platform/",
};

export interface SourceFile {
  /** Relative to `src`, with forward slashes. */
  path: string;
  text: string;
}

const IMPORT = /(?:\bfrom\s*|\bimport\s*\(?\s*)["']([^"']+)["']/g;

export const importsOf = (text: string): string[] => [...text.matchAll(IMPORT)].map((match) => match[1] ?? "");

/** Turns a specifier into a path under `src`; packages give `undefined`. */
function resolve(from: string, specifier: string): string | undefined {
  if (specifier.startsWith("@/")) return specifier.slice(2);
  if (!specifier.startsWith(".")) return undefined;
  const parts = from.split("/").slice(0, -1);
  for (const part of specifier.split("/")) {
    if (part === "..") parts.pop();
    else if (part !== ".") parts.push(part);
  }
  return parts.join("/");
}

const rank = (path: string): number => LAYERS.indexOf(path.split("/")[0] as Layer);

export function violations(files: readonly SourceFile[]): string[] {
  const found: string[] = [];
  for (const { path, text } of files) {
    const from = rank(path);
    // `main.tsx` starts everything.
    if (from < 0) continue;
    const [layer, slice] = path.split("/");
    for (const specifier of importsOf(text)) {
      const report = (reason: string) => found.push(`${path}: "${specifier}" ${reason}`);
      const door = Object.entries(DOORS).find(([name]) => specifier.startsWith(name));
      if (door && !path.startsWith(door[1])) report(`chỉ được dùng trong ${door[1]}`);
      const target = resolve(path, specifier);
      if (target === undefined) continue;
      const to = rank(target);
      const [toLayer, toSlice, ...inside] = target.split("/");
      if (to > from) report(`tầng ${layer} không được gọi lên tầng ${toLayer}`);
      else if (layer === "shared" || layer === "app") {
        if (to > 0 && to < from && inside.length > 0) report(`phải đi qua ${toLayer}/${toSlice}/index`);
      } else if (to === from && toSlice !== slice) report(`${layer}/${slice} không được gọi ${toLayer}/${toSlice}`);
      else if (to > 0 && to < from && inside.length > 0) report(`phải đi qua ${toLayer}/${toSlice}/index`);
    }
  }
  return found;
}
