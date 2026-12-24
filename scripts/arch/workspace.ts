import { resolve } from "node:path";
import type { Crate } from "./rules";

export const root = resolve(import.meta.dir, "..", "..");

export async function output(command: string[], cwd = root): Promise<string> {
  const child = Bun.spawn(command, { cwd, stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr, code] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  if (code !== 0) throw new Error(`${command.slice(0, 3).join(" ")} thất bại (mã ${code})\n${stderr}`);
  return stdout;
}

interface Metadata {
  packages: {
    name: string;
    manifest_path: string;
    dependencies: { name: string; kind: string | null; path?: string }[];
  }[];
}

const slash = (path: string) => path.replaceAll("\\", "/");

export async function loadCrates(cwd = root): Promise<Crate[]> {
  const metadata = JSON.parse(
    await output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd),
  ) as Metadata;
  const base = `${slash(cwd).toLowerCase()}/`;
  return metadata.packages.map((item) => {
    const manifest = slash(item.manifest_path);
    if (!manifest.toLowerCase().startsWith(base)) throw new Error(`Crate ngoài repo: ${manifest}`);
    const internal = item.dependencies.filter((d) => d.path);
    const product = new Set(internal.filter((d) => d.kind !== "dev").map((d) => d.name));
    return {
      name: item.name,
      path: manifest.slice(base.length).replace(/\/Cargo\.toml$/, ""),
      internal: internal.map((d) => d.name),
      dev: internal.map((d) => d.name).filter((name) => !product.has(name)),
      external: item.dependencies.filter((d) => !d.path && d.kind !== "dev").map((d) => d.name),
    };
  });
}
