import { copyFile, mkdir, readFile } from "node:fs/promises";
import { resolve, join } from "node:path";
import { dev } from "./dev";
import { packageArgs, PROGRAMS } from "./programs";
import { SOURCE_VARIABLE, stageVmPackage } from "./vm-package";

const root = resolve(import.meta.dir, "..");
const desktop = join(root, "apps", "desktop");
const apiClient = join(root, "packages", "api-client");
const bun = process.execPath;
const target = "x86_64-pc-windows-msvc";
const env = { ...process.env };
delete env.TAURI_CONFIG;
delete env.CARGO_TARGET_DIR;
// Dọn đầu ra cargo: tắt thanh tiến trình và chỉ hiện cảnh báo/lỗi,
// tránh ngập terminal (và nhật ký agent) bởi hàng trăm dòng Compiling/Finished.
env.CARGO_TERM_PROGRESS_WHEN = "never";
env.CARGO_TERM_QUIET = "true";

export async function run(command: string[], cwd = root) {
  console.log(`> ${command.map((part) => part === bun ? "bun" : part).join(" ")}`);
  const child = Bun.spawn(command, { cwd, env, stdin: "inherit", stdout: "inherit", stderr: "inherit" });
  if (await child.exited !== 0) throw new Error(`Command failed: ${command[0]} ${command[1]}`);
}

async function frontend() {
  await run([bun, "run", "build"], desktop);
}

async function lockedDependencies() {
  await run([bun, "install", "--frozen-lockfile"]);
  await run(["cargo", "fetch", "--locked", "--target", target]);
}

async function main() {
  const [action, ...options] = Bun.argv.slice(2);
  if (process.platform !== "win32" || process.arch !== "x64") throw new Error("G0 requires Windows x64.");
  const version = (await Bun.file(join(root, "package.json")).json()).packageManager;
  if (version !== `bun@${Bun.version}`) throw new Error(`Use ${version}.`);

  switch (action) {
    case "bootstrap":
      await run(["powershell.exe", "-NoProfile", "-File", "scripts/environment.ps1"]);
      await lockedDependencies();
      break;
    case "dev": {
      const config = await readFile(join(desktop, "src-tauri", "tauri.dev.conf.json"), "utf8");
      await dev(root, desktop, bun, { ...env, TAURI_CONFIG: config });
      break;
    }
    case "check":
      await lockedDependencies();
      await run([bun, "scripts/check-arch.ts"]);
      await run([bun, "run", "check"], desktop);
      await run([bun, "run", "typecheck"], apiClient);
      await run([bun, "scripts/check-protocol-drift.ts"]);
      await run([bun, "x", "--no-install", "oxlint", "--deny-warnings", join(root, "scripts"), join(root, "tests"), join(apiClient, "src"), join(apiClient, "test"), join(apiClient, "example")], desktop);
      await run(["cargo", "fmt", "--all", "--", "--check"]);
      await frontend();
      await run(["cargo", "clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings"]);
      break;
    case "test":
      await run([bun, "test", "apps/desktop/src", "apps/desktop/scripts", "./tests", "./packages", "./crates/edge/preview/tests"]);
      await frontend();
      // One build for the tests and the services the host starts from the programs beside it.
      await run(["cargo", "build", "--workspace", "--tests", "--bins", "--locked"]);
      env.WINDAGENT_SERVICES_READY = "1";
      // nextest gives each test its own process: many tests set environment variables.
      await run(["cargo", "nextest", "run", "--workspace", "--locked"]);
      await run(["cargo", "test", "--workspace", "--locked", "--doc"]);
      break;
    case "build": {
      // Asked before the long build. Machines need this package and nothing downloads it.
      const vmSource = process.env[SOURCE_VARIABLE];
      if (!vmSource) throw new Error(`Set ${SOURCE_VARIABLE} to the folder of the machine package (tools/vm-package/README.md).`);
      const vmPackage = join(desktop, "src-tauri", "vm");
      await run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "tools/guest-build/build.ps1"]);
      const bytes = await stageVmPackage(vmSource, join(root, "tools", "vm-package", "SHA256SUMS"), join(root, "target", "x86_64-unknown-linux-musl", "release"), vmPackage);
      console.log(`Machine package: ${Math.round(bytes / 1024 / 1024)} MiB`);
      await frontend();
      await run(["cargo", "build", "--locked", "--release", "--target", target, ...packageArgs(PROGRAMS)]);
      const binaries = join(desktop, "src-tauri", "binaries");
      await mkdir(binaries, { recursive: true });
      for (const program of PROGRAMS) {
        await copyFile(
          join(root, "target", target, "release", `${program}.exe`),
          join(binaries, `${program}-${target}.exe`),
        );
      }
      await run([bun, "x", "--no-install", "tauri", "build", "--ci", "--target", target, "--config", "src-tauri/tauri.production.conf.json", "--", "--locked"], desktop);
      break;
    }
    case "smoke":
      await run(["powershell.exe", "-NoProfile", "-File", "scripts/smoke.ps1", ...options]);
      break;
    default:
      throw new Error("Expected bootstrap, dev, check, test, build or smoke.");
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
