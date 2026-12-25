import { afterEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { GUEST_PROGRAMS, parseList, stageVmPackage } from "../scripts/vm-package";

const folders: string[] = [];
afterEach(async () => {
  for (const folder of folders.splice(0)) await rm(folder, { recursive: true, force: true });
});

const sha256 = (text: string) => createHash("sha256").update(text).digest("hex");

async function inputs() {
  const root = await mkdtemp(join(tmpdir(), "wa-vm-package-"));
  folders.push(root);
  for (const folder of ["source/bin", "guests"]) await mkdir(join(root, folder), { recursive: true });
  await writeFile(join(root, "source/bin/openvmm.exe"), "program");
  await writeFile(join(root, "source/unused.bin"), "not listed");
  for (const program of GUEST_PROGRAMS) await writeFile(join(root, "guests", program), program);
  await writeFile(join(root, "list"), `${sha256("program")}  bin/openvmm.exe\n`);
  const out = join(root, "out");
  return { root, out, stage: () => stageVmPackage(join(root, "source"), join(root, "list"), join(root, "guests"), out) };
}

test("ships the pinned files and the guest programs, each with its digest", async () => {
  const { out, stage } = await inputs();
  await mkdir(out);
  await writeFile(join(out, "old.bin"), "earlier build");
  await stage();
  const list = parseList(await readFile(join(out, "SHA256SUMS"), "utf8"));
  expect(list.map(({ name }) => name)).toEqual(["bin/openvmm.exe", ...GUEST_PROGRAMS.map((name) => `guest/${name}`)]);
  for (const { digest, name } of list) expect(sha256(await readFile(join(out, name), "utf8"))).toBe(digest);
  expect(existsSync(join(out, "unused.bin"))).toBe(false);
  expect(existsSync(join(out, "old.bin"))).toBe(false);
});

test("refuses a file that differs from the pinned one", async () => {
  const { root, out, stage } = await inputs();
  await writeFile(join(root, "source/bin/openvmm.exe"), "other");
  await expect(stage()).rejects.toThrow("is not the pinned file");
  expect(existsSync(join(out, "SHA256SUMS"))).toBe(false);
});

test("the pinned list has what a machine starts from, and the licences", async () => {
  const names = parseList(await readFile(resolve(import.meta.dir, "../tools/vm-package/SHA256SUMS"), "utf8")).map(({ name }) => name);
  for (const name of [
    "bin/openvmm.exe", "guest/vmlinux", "guest/initramfs.cpio.gz", "guest/initramfs-root.cpio.gz", "guest/ubuntu-distro.erofs",
    "guest/ubuntu-smoke-scratch.ext4", "LICENSE", "licenses/COPYING-LINUX", "licenses/LICENSE-OPENVMM", "THIRD_PARTY_NOTICES.md",
  ]) expect(names).toContain(name);
});
