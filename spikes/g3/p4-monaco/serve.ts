// Serves dist/ with a CSP taken from --variant (csp-variants.txt) or --csp "<string>".
// --report adds report-uri /csp-report and appends POSTed reports to csp-reports.jsonl.
import { appendFileSync, readFileSync } from "node:fs";
import { extname, join, normalize } from "node:path";

const args = Bun.argv.slice(2);
const flag = (name: string) => {
  const index = args.indexOf(name);
  return index === -1 ? undefined : args[index + 1];
};

function variantCsp(name: string): string {
  const line = readFileSync(join(import.meta.dir, "csp-variants.txt"), "utf8")
    .split(/\r?\n/)
    .find((candidate) => candidate.startsWith(`${name}:`));
  if (!line) throw new Error(`Unknown variant: ${name}`);
  return line.slice(name.length + 2).trim();
}

const variant = flag("--variant") ?? "V0";
const csp = flag("--csp") ?? variantCsp(variant);
const port = Number(flag("--port") ?? 8787);
const header = args.includes("--report") ? `${csp}; report-uri /csp-report` : csp;
const root = join(import.meta.dir, "dist");
const reportsFile = join(import.meta.dir, "csp-reports.jsonl");

const types: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".ttf": "font/ttf",
  ".woff2": "font/woff2",
  ".svg": "image/svg+xml",
  ".map": "application/json; charset=utf-8",
};

function localFile(pathname: string): string | null {
  const path = normalize(join(root, pathname === "/" ? "index.html" : decodeURIComponent(pathname)));
  return path.startsWith(root) ? path : null;
}

const server = Bun.serve({
  hostname: "127.0.0.1",
  port,
  async fetch(request) {
    const url = new URL(request.url);
    if (args.includes("--report") && url.pathname === "/csp-report" && request.method === "POST") {
      const body = await request.text();
      let report: unknown = body;
      try {
        report = JSON.parse(body);
      } catch {
        // keep the raw body
      }
      appendFileSync(reportsFile, `${JSON.stringify({ at: new Date().toISOString(), report })}\n`);
      return new Response(null, { status: 204 });
    }

    const path = localFile(url.pathname);
    const file = path && Bun.file(path);
    if (file && (await file.exists())) {
      return new Response(file, {
        headers: {
          "Content-Security-Policy": header,
          "Content-Type": types[extname(path).toLowerCase()] ?? "application/octet-stream",
          "Cache-Control": "no-store",
        },
      });
    }
    return new Response("not found", {
      status: 404,
      headers: { "Content-Security-Policy": header, "Content-Type": "text/plain" },
    });
  },
});

console.log(`serving ${root} at http://127.0.0.1:${server.port}`);
console.log(`variant=${variant} report=${args.includes("--report")}`);
console.log(`Content-Security-Policy: ${header}`);
