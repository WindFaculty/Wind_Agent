import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");
const committedSchema = "crates/protocol/schema/protocol.v3.schema.json";
const committedTs = "apps/desktop/src/generated/protocol.ts";

function firstDifference(generated: string, committed: string): string {
  const a = generated.split("\n");
  const b = committed.split("\n");
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    if (a[i] !== b[i]) {
      return `line ${i + 1}\n  generated: ${JSON.stringify(a[i])}\n  committed: ${JSON.stringify(b[i])}`;
    }
  }
  return "(no line difference)";
}

async function run(command: string[], label: string): Promise<void> {
  const child = Bun.spawn({ cmd: command, cwd: root, stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  if (exitCode !== 0) {
    throw new Error(`${label} failed (exit ${exitCode})\n${stdout}${stderr}`);
  }
}

const tmp = await mkdtemp(join(tmpdir(), "windagent-protocol-drift-"));
try {
  const schema = join(tmp, "protocol.v3.schema.json");
  const ts = join(tmp, "protocol.ts");

  await run(
    ["cargo", "run", "--quiet", "--locked", "--bin", "gen-schema", "-p", "windagent-protocol", "--", schema],
    "gen-schema",
  );
  await run([process.execPath, "scripts/gen-protocol.ts", schema, ts], "gen-protocol");

  let drifted = false;
  for (const [generatedPath, committedPath] of [
    [schema, committedSchema],
    [ts, committedTs],
  ] as const) {
    const generated = await readFile(generatedPath, "utf8");
    const committed = await readFile(join(root, committedPath), "utf8").catch(() => null);
    if (committed === null) {
      console.error(`DRIFT: missing committed file ${committedPath}`);
      drifted = true;
    } else if (generated !== committed) {
      console.error(`DRIFT: ${committedPath} differs from regenerated output`);
      console.error(firstDifference(generated, committed));
      drifted = true;
    }
  }

  if (drifted) {
    process.exitCode = 1;
  } else {
    console.log(`no drift: ${committedSchema} and ${committedTs} match regenerated output`);
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
} finally {
  await rm(tmp, { recursive: true, force: true });
}
