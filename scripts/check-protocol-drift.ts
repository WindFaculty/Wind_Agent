import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");

interface Contract {
  package: string;
  bin: string;
  schema: string;
  generator: string;
  /** Argument of the generator, and the files it writes there. */
  output: string;
  files: string[];
}

const contracts: Contract[] = [
  {
    package: "windagent-protocol",
    bin: "gen-schema",
    schema: "crates/protocol/schema/protocol.v3.schema.json",
    generator: "scripts/gen-protocol.ts",
    output: "apps/desktop/src/generated/protocol.ts",
    files: [""],
  },
  {
    package: "windagent-api-v4",
    bin: "gen-api-v4",
    schema: "crates/edge/api-v4/schema/api.v4.json",
    generator: "scripts/gen-api-v4.ts",
    output: "packages/api-client/src/generated",
    files: ["types.ts", "methods.ts"],
  },
];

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

async function matches(generatedPath: string, committedPath: string): Promise<boolean> {
  const generated = await readFile(generatedPath, "utf8");
  const committed = await readFile(join(root, committedPath), "utf8").catch(() => null);
  if (committed === null) {
    console.error(`DRIFT: missing committed file ${committedPath}`);
    return false;
  }
  if (generated !== committed) {
    console.error(`DRIFT: ${committedPath} differs from regenerated output`);
    console.error(firstDifference(generated, committed));
    return false;
  }
  return true;
}

const tmp = await mkdtemp(join(tmpdir(), "windagent-protocol-drift-"));
try {
  let drifted = false;
  for (const contract of contracts) {
    const schema = join(tmp, `${contract.bin}.json`);
    const output = join(tmp, contract.bin);
    await run(
      ["cargo", "run", "--quiet", "--locked", "--bin", contract.bin, "-p", contract.package, "--", schema],
      contract.bin,
    );
    await run([process.execPath, contract.generator, schema, output], contract.generator);

    const pairs: [string, string][] = [
      [schema, contract.schema],
      ...contract.files.map((file): [string, string] => [
        join(output, file),
        file === "" ? contract.output : `${contract.output}/${file}`,
      ]),
    ];
    for (const [generated, committed] of pairs) {
      if (!(await matches(generated, committed))) drifted = true;
    }
  }
  if (drifted) {
    process.exitCode = 1;
  } else {
    console.log("no drift: generated protocol files are up to date");
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
} finally {
  await rm(tmp, { recursive: true, force: true });
}
