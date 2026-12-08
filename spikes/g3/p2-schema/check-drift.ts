import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const root = import.meta.dir;
process.chdir(root);

const tmp = await mkdtemp(join(tmpdir(), "windagent-p2-drift-"));
const schemaDir = join(tmp, "schema");
const generatedSchema = join(schemaDir, "protocol.schema.json");
const generatedTs = join(tmp, "protocol.ts");

function run(cmd: string[], label: string): void {
  const result = Bun.spawnSync({ cmd, cwd: root, stdout: "pipe", stderr: "pipe" });
  if (!result.success) {
    throw new Error(
      `${label} failed (exit ${result.exitCode})\n${result.stdout.toString()}${result.stderr.toString()}`
    );
  }
}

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

try {
  run(["cargo", "run", "--quiet", "--bin", "gen-schema", "--", schemaDir], "gen-schema");
  run([process.execPath, "tools/gen-ts.ts", generatedSchema, generatedTs], "gen-ts");

  const targets: Array<[string, string]> = [
    [generatedSchema, "schema/protocol.schema.json"],
    [generatedTs, "ts/protocol.ts"]
  ];

  let drifted = false;
  for (const [generatedPath, committedPath] of targets) {
    const generated = await readFile(generatedPath, "utf8");
    const committed = await readFile(committedPath, "utf8").catch(() => null);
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
    console.log("no drift: schema/protocol.schema.json and ts/protocol.ts match regenerated output");
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
} finally {
  await rm(tmp, { recursive: true, force: true });
}
