export type FileKind = "html" | "markdown" | "csv" | "image" | "code";

const KINDS: Record<string, FileKind> = {
  html: "html",
  htm: "html",
  md: "markdown",
  markdown: "markdown",
  csv: "csv",
  tsv: "csv",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  avif: "image",
  bmp: "image",
  ico: "image",
};

/** How a file is shown. SVG is text the user may want to edit, so it stays code. */
export const kindOf = (path: string): FileKind =>
  KINDS[path.slice(path.lastIndexOf(".") + 1).toLowerCase()] ?? "code";
