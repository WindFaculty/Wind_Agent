/**
 * Cho Rust CI biết nội dung này đã được một lượt chạy trước kiểm chưa, để không chạy lại lần hai.
 *
 * Một commit được coi là đã kiểm khi có lượt `push` xanh mà mọi tệp Rust CI theo dõi giống hệt.
 * Không hỏi được GitHub thì trả lời "chưa", tức là chạy đủ.
 */
import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { root } from "./arch/workspace";

const WORKFLOW = ".github/workflows/rust-ci.yml";

type Run = { head_sha: string; html_url: string };

/** Đường dẫn mà workflow theo dõi, đọc từ chính workflow để hai nơi không lệch nhau. */
export async function watchedPaths(cwd = root): Promise<string[]> {
  const workflow = Bun.YAML.parse(await Bun.file(join(cwd, WORKFLOW)).text()) as { on: { push: { paths: string[] } } };
  return workflow.on.push.paths.map((path) => `:(glob)${path}`);
}

/** Lượt xanh đầu tiên có nội dung giống `HEAD` ở các đường dẫn đã cho. */
export function findSeen(runs: Run[], paths: string[], cwd = root): Run | undefined {
  const git = (...args: string[]) => Bun.spawnSync(["git", ...args], { cwd, stdout: "ignore", stderr: "ignore" }).exitCode === 0;
  const checked = new Set<string>();
  return runs.find(({ head_sha }) => {
    if (checked.has(head_sha)) return false;
    checked.add(head_sha);
    // Commit không còn trong lịch sử thì `git diff` lỗi, nên không bao giờ được tính là giống.
    return git("diff", "--quiet", head_sha, "HEAD", "--", ...paths);
  });
}

/** Mã của các thư viện ngoài trong Cargo.lock; crate nội bộ đổi thì mã giữ nguyên. */
export function externalDeps(lock: string): string {
  const { package: packages } = Bun.TOML.parse(lock) as { package: { name: string; version: string; source?: string }[] };
  const external = packages.filter((item) => item.source).map((item) => `${item.name}@${item.version}@${item.source}`);
  return new Bun.CryptoHasher("sha256").update(external.sort().join("\n")).digest("hex").slice(0, 16);
}

async function greenRuns(): Promise<Run[]> {
  const { GITHUB_API_URL, GITHUB_REPOSITORY, GITHUB_TOKEN } = process.env;
  // Chỉ tin lượt `push`: pull request từ fork có thể sửa workflow cho nó luôn xanh.
  const url = `${GITHUB_API_URL}/repos/${GITHUB_REPOSITORY}/actions/workflows/rust-ci.yml/runs?event=push&status=success&per_page=50`;
  const response = await fetch(url, { headers: { authorization: `Bearer ${GITHUB_TOKEN}` }, signal: AbortSignal.timeout(20_000) });
  if (!response.ok) throw new Error(`GitHub trả lời ${response.status}`);
  return ((await response.json()) as { workflow_runs: Run[] }).workflow_runs;
}

async function main() {
  let seen: Run | undefined;
  if (process.env.GITHUB_EVENT_NAME === "push") {
    try {
      seen = findSeen(await greenRuns(), await watchedPaths());
    } catch (error) {
      console.log(`Không hỏi được các lượt trước, chạy đủ: ${error instanceof Error ? error.message : error}`);
    }
  }
  console.log(seen ? `Nội dung này đã xanh ở ${seen.html_url}` : "Nội dung này chưa được kiểm");
  const deps = externalDeps(await Bun.file(join(root, "Cargo.lock")).text());
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `seen=${seen !== undefined}\ndeps=${deps}\n`);
}

if (import.meta.main) await main();
