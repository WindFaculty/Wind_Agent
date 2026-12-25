/**
 * Puts the machine package beside the desktop app for the installer: the pinned files of
 * `tools/vm-package/SHA256SUMS` and the two Linux programs built from this repository.
 * The host reads the list and copies the files on the first start of a machine
 * (crates/services/vm/manager/src/shipped.rs).
 */
import { createHash } from "node:crypto";
import { copyFile, mkdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

/** Built by `tools/guest-build/build.ps1`. */
export const GUEST_PROGRAMS = ["windagent-guest-runtime", "windagent-guestd"];
export const SOURCE_VARIABLE = "WINDAGENT_NVX_RUNTIME_ROOT";

type Entry = { digest: string; name: string };

export function parseList(text: string): Entry[] {
  return text.split(/\r?\n/).filter(Boolean).map((line) => {
    const [, digest, name] = /^([0-9a-f]{64}) {2}(\S.*)$/.exec(line) ?? [];
    if (!digest || !name) throw new Error(`Unexpected line in the list of the machine package: ${line}`);
    return { digest, name };
  });
}

const digestOf = async (path: string) => createHash("sha256").update(await readFile(path)).digest("hex");

export async function stageVmPackage(source: string, list: string, guests: string, out: string): Promise<number> {
  const pinned = parseList(await readFile(list, "utf8"));
  // Files of an earlier build must not ship.
  await rm(out, { recursive: true, force: true });
  const entries: Entry[] = [];
  let bytes = 0;
  const add = async (from: string, name: string, expected?: string) => {
    const to = join(out, name);
    await mkdir(dirname(to), { recursive: true });
    await copyFile(from, to);
    const digest = await digestOf(to);
    if (expected && digest !== expected) throw new Error(`${from} is not the pinned file (${digest}).`);
    entries.push({ digest, name });
    bytes += (await stat(to)).size;
  };
  for (const { digest, name } of pinned) await add(join(source, name), name, digest);
  for (const program of GUEST_PROGRAMS) await add(join(guests, program), `guest/${program}`);
  await writeFile(join(out, "SHA256SUMS"), entries.map(({ digest, name }) => `${digest}  ${name}\n`).join(""));
  return bytes;
}
