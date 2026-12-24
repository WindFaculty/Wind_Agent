/**
 * Git operations on the sample repository, CI helpers and the worktree
 * registry. Commits and pushes change the repository state that `git.status`
 * reads back; a commit message containing "WIP" makes the pre-commit hook fail
 * so that `git.fix.commit` has something to fix.
 */
import type {
  GitCiRun,
  GitCommitResult,
  GitConflictEntry,
  GitFileEntry,
  GitOperationKind,
  GitPushMode,
  GitStatusResult,
  ModelRef,
  OrchestrationTask,
  OrchestrationWorker,
  UsageCall,
  WorktreeCleanupApplyResult,
  WorktreeCleanupEntry,
  WorktreeCleanupRules,
  WorktreeEntry,
  WorktreeGitState,
  WorktreeKeepReason,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers, MockHost } from "../server";
import { DEFAULT_MODEL, MOCK_WORKSPACE_ID, type Store } from "../state";
import { currentSetting } from "./setting";

interface RepoState {
  workspace_id: string;
  is_repo: boolean;
  root: string;
  branch?: string;
  detached: boolean;
  head_sha?: string;
  upstream?: string;
  ahead: number;
  behind: number;
  staged: GitFileEntry[];
  unstaged: GitFileEntry[];
  untracked: string[];
  conflicts: GitConflictEntry[];
  operation?: GitOperationKind;
  commit_failure?: { message: string; staged_files: number; created_ms: number };
  commits: { sha: string; message: string; created_ms: number }[];
  runs: GitCiRun[];
}

interface WorktreeRecord {
  entry: Omit<WorktreeEntry, "age_ms" | "in_use">;
}

interface GitState {
  repos: Map<string, RepoState>;
  worktrees: Map<string, WorktreeRecord>;
}

const states = new WeakMap<Store, GitState>();

function stateOf(store: Store): GitState {
  let state = states.get(store);
  if (!state) {
    state = { repos: new Map(), worktrees: new Map() };
    states.set(store, state);
  }
  return state;
}

function fakeSha(seed: string): string {
  let out = "";
  for (let lane = 0; lane < 5; lane++) {
    let hash = (0x811c9dc5 ^ Math.imul(lane + 1, 0x9e3779b1)) >>> 0;
    for (const char of seed) {
      hash ^= char.charCodeAt(0) + lane;
      hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    out += hash.toString(16).padStart(8, "0");
  }
  return out;
}

function activeWorker(store: Store, workerId: string | undefined): boolean {
  if (workerId === undefined) return false;
  for (const plan of store.plans.values()) {
    for (const task of plan.tasks) {
      for (const worker of task.workers) {
        if (worker.worker_id !== workerId) continue;
        return ["queued", "starting", "running", "waiting_user", "pausing", "paused"].includes(worker.state);
      }
    }
  }
  return false;
}

function worktreeView(store: Store, record: WorktreeRecord): WorktreeEntry {
  const now = store.now();
  return {
    ...record.entry,
    age_ms: Math.max(0, now - record.entry.created_ms),
    in_use: activeWorker(store, record.entry.worker_id),
  };
}

function seedWorktree(entry: Omit<WorktreeEntry, "age_ms" | "in_use">): WorktreeRecord {
  return { entry };
}

export function seedGit(store: Store): void {
  const state = stateOf(store);
  const now = store.now();
  const head = "4f2c9a1b7e3d5c6f8a9b0c1d2e3f4a5b6c7d8e9f";
  const branch = "feat/ui-redesign";
  const runs: GitCiRun[] = [
    {
      run_id: "18473920115",
      workflow_name: "ci",
      display_title: "feat: giao diện mới 5 trang",
      head_branch: branch,
      status: "completed",
      conclusion: "failure",
      url: "https://github.com/wind-agent/wind-agent/actions/runs/18473920115",
      created_ms: now - 1_800_000,
    },
    {
      run_id: "18472010402",
      workflow_name: "ci",
      display_title: "docs: khảo sát giao diện cũ",
      head_branch: branch,
      status: "completed",
      conclusion: "success",
      url: "https://github.com/wind-agent/wind-agent/actions/runs/18472010402",
      created_ms: now - 86_400_000,
    },
  ];
  state.repos.set(MOCK_WORKSPACE_ID, {
    workspace_id: MOCK_WORKSPACE_ID,
    is_repo: true,
    root: "D:/du-an/Wind_Agent",
    branch,
    detached: false,
    head_sha: head,
    upstream: `origin/${branch}`,
    ahead: 2,
    behind: 0,
    staged: [{ path: "docs/khao-sat.md", status: "modified" }],
    unstaged: [
      { path: "src/app/AppShell.tsx", status: "modified" },
      { path: "src/chat/Composer.tsx", status: "modified" },
    ],
    untracked: ["docs/ke-hoach.html"],
    conflicts: [],
    commits: [
      {
        sha: fakeSha(`${head}-1`),
        message: "feat: giao diện mới 5 trang",
        created_ms: now - 7_200_000,
      },
      {
        sha: fakeSha(`${head}-2`),
        message: "docs: khảo sát giao diện cũ",
        created_ms: now - 86_400_000,
      },
    ],
    runs,
  });

  const plan = [...store.plans.values()][0];
  const runningWorker = plan?.tasks
    .flatMap((task) => task.workers)
    .find((worker) => worker.title === "Khung trang và thanh bên");
  const runningRunId = plan?.run.run_id;
  const gitstate = (
    head_sha: string,
    extra: {
      branch?: string;
      dirty?: boolean;
      changed_files?: number;
      untracked_files?: number;
      unmerged_commits?: number;
      unmerged_subjects?: string[];
    } = {},
  ): WorktreeGitState => ({
    head_sha,
    dirty: extra.dirty ?? false,
    changed_files: extra.changed_files ?? 0,
    untracked_files: extra.untracked_files ?? 0,
    unmerged_commits: extra.unmerged_commits ?? 0,
    unmerged_subjects: extra.unmerged_subjects ?? [],
    ...(extra.branch !== undefined && { branch: extra.branch }),
  });
  const add = (entry: Omit<WorktreeEntry, "age_ms" | "in_use">): void => {
    state.worktrees.set(entry.worktree_id, seedWorktree(entry));
  };
  add({
    worktree_id: "wt_000001",
    path: "D:/du-an/wa-wt/redesign-shell",
    state: "ready",
    workspace_id: MOCK_WORKSPACE_ID,
    ...(runningRunId !== undefined && { orchestration_run_id: runningRunId }),
    ...(runningWorker !== undefined && {
      task_id: runningWorker.task_id,
      worker_id: runningWorker.worker_id,
    }),
    created_ms: now - 20 * 60_000,
    exists: true,
    size_bytes: 2_048_000_000,
    size_partial: false,
    target_skipped: true,
    git: gitstate("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", { branch: "codex/khung-trang" }),
  });
  add({
    worktree_id: "wt_000002",
    path: "D:/du-an/wa-wt/redesign-abandoned",
    state: "leftover",
    workspace_id: MOCK_WORKSPACE_ID,
    created_ms: now - 6 * 86_400_000,
    exists: true,
    size_bytes: 1_310_720_000,
    size_partial: false,
    target_skipped: true,
    git: gitstate("b2c3d4e5f60718293a4b5c6d7e8f90123456789a", { branch: "old/redesign" }),
  });
  add({
    worktree_id: "wt_000003",
    path: "D:/du-an/wa-wt/redesign-dirty",
    state: "discarded",
    workspace_id: MOCK_WORKSPACE_ID,
    created_ms: now - 4 * 86_400_000,
    exists: true,
    size_bytes: 812_000_000,
    size_partial: true,
    target_skipped: false,
    git: gitstate("c3d4e5f60718293a4b5c6d7e8f90123456789ab1", {
      branch: "wip/bo-cuc-moi",
      dirty: true,
      changed_files: 3,
      untracked_files: 1,
      unmerged_commits: 1,
      unmerged_subjects: ["wip: thử bố cục mới"],
    }),
  });
  add({
    worktree_id: "wt_000004",
    path: "D:/du-an/wa-wt/redesign-merge",
    state: "merging",
    workspace_id: MOCK_WORKSPACE_ID,
    created_ms: now - 10 * 86_400_000,
    exists: true,
    size_bytes: 980_000_000,
    size_partial: false,
    target_skipped: true,
    git: gitstate("d4e5f60718293a4b5c6d7e8f90123456789abc12", { branch: "feat/gop-nhanh" }),
  });
}

function requireRepo(host: MockHost, workspaceId: string): RepoState {
  const repo = stateOf(host.store).repos.get(workspaceId);
  if (!repo || !repo.is_repo) {
    fail("invalid_state", "Workspace chưa phải là kho Git.", { state: "not_repo" });
  }
  return repo;
}

function repoOrEmpty(store: Store, workspaceId: string): RepoState {
  let repo = stateOf(store).repos.get(workspaceId);
  if (!repo) {
    repo = {
      workspace_id: workspaceId,
      is_repo: false,
      root: "",
      detached: false,
      ahead: 0,
      behind: 0,
      staged: [],
      unstaged: [],
      untracked: [],
      conflicts: [],
      commits: [],
      runs: [],
    };
    stateOf(store).repos.set(workspaceId, repo);
  }
  return repo;
}

function statusView(host: MockHost, repo: RepoState): GitStatusResult {
  return {
    workspace_id: repo.workspace_id,
    is_repo: repo.is_repo,
    root: repo.root,
    ...(repo.branch !== undefined && { branch: repo.branch }),
    detached: repo.detached,
    ...(repo.head_sha !== undefined && { head_sha: repo.head_sha }),
    ...(repo.upstream !== undefined && { upstream: repo.upstream }),
    ahead: repo.ahead,
    behind: repo.behind,
    staged: repo.staged,
    unstaged: repo.unstaged,
    untracked: repo.untracked,
    conflicts: repo.conflicts,
    ...(repo.operation !== undefined && { operation: repo.operation }),
    ...(repo.commit_failure !== undefined && { commit_failure: repo.commit_failure }),
    watermark: host.bus.watermark(`workspace:${repo.workspace_id}`),
  };
}

function draftModel(store: Store, wanted: ModelRef | undefined): ModelRef {
  return wanted ?? currentSetting(store).git_ai.model_ref ?? DEFAULT_MODEL;
}

function recordDraftCall(store: Store, model: ModelRef, startedMs: number, tokens: [number, number]): void {
  const ended = store.now();
  const call: UsageCall = {
    call_id: store.id("call"),
    provider_id: model.provider_id,
    model_id: model.model_id,
    caller: { kind: "system" },
    attempts: [model],
    started_ms: startedMs,
    ended_ms: ended,
    duration_ms: Math.max(0, ended - startedMs),
    usage: {
      input_tokens: tokens[0],
      output_tokens: tokens[1],
      reasoning_tokens: 0,
      cached_tokens: 0,
    },
    cost_usd: "0.01",
    ok: true,
  };
  store.recordUsage(call);
}

function openFixSession(
  host: MockHost,
  workspaceId: string,
  title: string,
  model: ModelRef,
  prompt: string,
): { session_id: string; turn_id: string } {
  const record = host.store.addSession({ workspace_id: workspaceId, model_ref: model, title });
  const now = host.store.now();
  const turnId = host.store.id("trn");
  record.turns.push({
    turn_id: turnId,
    session_id: record.session.session_id,
    state: "completed",
    model_ref: model,
    started_ms: now,
    finished_ms: now,
  });
  host.store.addItem(
    record,
    { type: "user_message", content: [{ type: "text", text: prompt }], origin: "user", spoken: false },
    true,
    turnId,
  );
  host.store.addItem(
    record,
    {
      type: "assistant_message",
      spoken: false,
      text: "Mình đã xem nội dung lỗi và chuẩn bị cách sửa. Bạn duyệt thì mình chạy tiếp.",
    },
    true,
    turnId,
  );
  return { session_id: record.session.session_id, turn_id: turnId };
}

export const gitHandlers = {
  "git.status": ({ workspace_id }, { host }) =>
    statusView(host, repoOrEmpty(host.store, workspace_id)),
  "git.commit.create": ({ workspace_id, message: raw }, { host }): GitCommitResult => {
    const message = raw.trim();
    if (!message) invalid("message", "Commit message không được để trống.");
    const repo = requireRepo(host, workspace_id);
    if (repo.staged.length === 0) {
      fail("invalid_state", "Chưa có tệp nào được stage.", { state: "nothing_staged" });
    }
    const staged = repo.staged.map((entry) => ({ ...entry }));
    if (/WIP/i.test(message)) {
      const output =
        "pre-commit hook: phát hiện thay đổi chưa hoàn chỉnh (WIP).\n" +
        "Sửa xong hoặc bỏ `WIP` khỏi commit message rồi commit lại.\n";
      repo.commit_failure = { message, staged_files: staged.length, created_ms: host.store.now() };
      return {
        ok: false,
        output: host.store.putText(output),
        output_truncated: false,
        hook_failed: true,
        staged_files: staged,
        failure_saved: true,
      };
    }
    const sha = fakeSha(`${repo.head_sha ?? ""}-${message}-${host.store.now()}`);
    repo.head_sha = sha;
    repo.ahead += 1;
    repo.staged = [];
    delete repo.commit_failure;
    repo.commits.unshift({ sha, message, created_ms: host.store.now() });
    const output = `[${repo.branch ?? "HEAD"} ${sha.slice(0, 7)}] ${message}\n ${staged.length} file changed\n`;
    return {
      ok: true,
      commit_sha: sha,
      output: host.store.putText(output),
      output_truncated: false,
      hook_failed: false,
      staged_files: staged,
      failure_saved: false,
    };
  },
  "git.push": ({ workspace_id, mode = "normal", confirm }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    const pushMode: GitPushMode = mode;
    if (pushMode === "force_with_lease" && confirm !== true) {
      invalid("confirm", "force_with_lease cần confirm=true.");
    }
    repo.ahead = 0;
    const output =
      pushMode === "force_with_lease"
        ? `+ ${repo.head_sha?.slice(0, 7) ?? "0000000"}...${repo.head_sha?.slice(0, 7) ?? "0000000"} ${repo.branch ?? "HEAD"} -> ${repo.branch ?? "HEAD"} (forced update)\n`
        : `To https://github.com/wind-agent/wind-agent.git\n   ${repo.head_sha?.slice(0, 7) ?? "0000000"}..${repo.head_sha?.slice(0, 7) ?? "0000000"}  ${repo.branch ?? "HEAD"} -> ${repo.branch ?? "HEAD"}\n`;
    return {
      ok: true,
      rejected: false,
      mode: pushMode,
      output: host.store.putText(output),
      output_truncated: false,
    };
  },
  "git.continue": ({ workspace_id }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    if (repo.operation === undefined) {
      fail("invalid_state", "Không có thao tác nào đang dừng.", { state: "none" });
    }
    if (repo.conflicts.length > 0) {
      fail("invalid_state", "Còn tệp xung đột chưa giải quyết.", { state: "conflicts" });
    }
    delete repo.operation;
    return {
      ok: true,
      completed: true,
      conflicts: [],
      output: host.store.putText("Đã tiếp tục và kết thúc thao tác Git đang dừng.\n"),
      output_truncated: false,
    };
  },
  "git.commit.draft": ({ workspace_id, template, model_ref }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    if (repo.staged.length === 0) {
      fail("invalid_state", "Chưa có tệp nào được stage.", { state: "nothing_staged" });
    }
    const model = draftModel(host.store, model_ref);
    const started = host.store.now();
    const paths = repo.staged.map((entry) => entry.path);
    const docsOnly = paths.every((path) => path.startsWith("docs/"));
    const message = docsOnly
      ? `docs: cập nhật ${paths.map((path) => path.replace(/^docs\//, "")).join(", ")}`
      : `chore: cập nhật ${paths.length} tệp`;
    const prompt = [
      template ?? "Viết commit message ngắn bằng tiếng Anh cho các thay đổi đã stage.",
      `Tệp: ${paths.join(", ")}`,
    ].join("\n");
    recordDraftCall(host.store, model, started, [1_200, 90]);
    return { message, prompt, model_ref: model, warnings: [] };
  },
  "git.pr.draft": ({ workspace_id, base, current_title, current_body, template, model_ref }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    if (!base.trim()) invalid("base", "Nhánh đích không được để trống.");
    const model = draftModel(host.store, model_ref);
    const started = host.store.now();
    const title = current_title?.trim() || `Cập nhật giao diện: ${repo.branch ?? "nhánh hiện tại"}`;
    const body =
      current_body?.trim() ||
      `## Thay đổi\n- ${repo.commits.length} commit trên \`${repo.branch ?? "HEAD"}\`\n\n## Kiểm tra\n- \`bun run test\`\n`;
    const prompt = [
      template ?? "Viết tiêu đề và mô tả pull request bằng tiếng Việt.",
      `Nhánh: ${repo.branch ?? "HEAD"} -> ${base}`,
    ].join("\n");
    recordDraftCall(host.store, model, started, [1_800, 160]);
    return { title, body, prompt, model_ref: model, warnings: [] };
  },
  "git.fix.commit": ({ workspace_id, model_ref }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    const failure = repo.commit_failure;
    if (!failure) {
      fail("invalid_state", "Không có commit lỗi nào để sửa.", { state: "no_failure" });
    }
    const model = draftModel(host.store, model_ref);
    const prompt = `Commit trước bị hook từ chối.\n\nCommit message: ${failure.message}\nSố tệp đã stage: ${failure.staged_files}\n\nHãy đọc lỗi của hook, sửa phần mã liên quan rồi commit lại.`;
    const opened = openFixSession(host, workspace_id, "Sửa lỗi commit", model, prompt);
    return { ...opened, prompt, model_ref: model, warnings: [] };
  },
  "git.fix.conflict": ({ workspace_id, model_ref }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    if (repo.operation === undefined || repo.conflicts.length === 0) {
      fail("invalid_state", "Không có xung đột nào đang chờ giải quyết.", { state: "no_conflicts" });
    }
    const model = draftModel(host.store, model_ref);
    const names = repo.conflicts.map((entry) => entry.path).join(", ");
    const prompt = `Thao tác ${repo.operation} đang dừng vì xung đột ở: ${names}.\n\nHãy giải quyết xung đột giữ đúng ý của cả hai nhánh rồi tiếp tục thao tác.`;
    const opened = openFixSession(host, workspace_id, "Giải xung đột", model, prompt);
    return { ...opened, prompt, model_ref: model, warnings: [] };
  },
  "git.ci.list": ({ workspace_id, limit }, { host }) => {
    const repo = repoOrEmpty(host.store, workspace_id);
    const runs = [...repo.runs].sort((a, b) => (b.created_ms ?? 0) - (a.created_ms ?? 0));
    return { available: true, items: runs.slice(0, limit ?? 10) };
  },
  "git.ci.log": ({ workspace_id, run_id }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    if (!repo.runs.some((run) => run.run_id === run_id)) {
      fail("not_found", "Không tìm thấy lần chạy CI.", { state: run_id });
    }
    const text = [
      `gh run view ${run_id} --log-failed`,
      `X ${repo.branch ?? "HEAD"}  9c2d41a  Chạy kiểm thử`,
      "  lỗi: thanh cuộc gọi không đóng khi mất mạng",
      "  lỗi: Enter gửi tin khi bộ gõ tiếng Việt chưa xong",
      "2 test lỗi, 12 test đạt",
      "",
    ].join("\n");
    return { ok: true, output: host.store.putText(text), output_truncated: false };
  },
  "git.ci.fix": ({ workspace_id, run_id, model_ref, title }, { host }) => {
    const repo = requireRepo(host, workspace_id);
    const run = repo.runs.find((entry) => entry.run_id === run_id);
    if (!run) fail("not_found", "Không tìm thấy lần chạy CI.", { state: run_id });
    const model = draftModel(host.store, model_ref);
    const taskTitle = title?.trim() || `Sửa CI run ${run_id}`;
    const spec = `Đọc log lỗi của CI run ${run_id} trên nhánh ${repo.branch ?? "HEAD"}, sửa các test lỗi và chạy lại kiểm thử.`;
    const session = host.store.addSession({
      workspace_id,
      model_ref: model,
      title: taskTitle,
      mode: "autonomous",
    });
    const now = host.store.now();
    const runId = host.store.id("orc");
    const taskId = host.store.id("tsk");
    const workerId = host.store.id("wrk");
    const worker: OrchestrationWorker = {
      worker_id: workerId,
      task_id: taskId,
      title: taskTitle,
      runner: "internal",
      model_ref: model,
      place: { type: "host" },
      state: "running",
      activity: "Đọc log lỗi CI",
      started_ms: now,
      calls: 0,
      usage: { input_tokens: 0, output_tokens: 0, reasoning_tokens: 0, cached_tokens: 0 },
      cost_usd: "0.00",
      files: [],
      progress: 0,
      session_id: session.session.session_id,
      spec,
    };
    const task: OrchestrationTask = {
      task_id: taskId,
      kind: "work",
      title: taskTitle,
      spec,
      deps: [],
      state: "running",
      started_ms: now,
      progress: 0,
      workers: [worker],
    };
    host.store.plans.set(runId, {
      run: {
        run_id: runId,
        objective: taskTitle,
        workspace_id,
        coordinator_session_id: session.session.session_id,
        state: "running",
        started_ms: now,
        created_ms: now,
        updated_ms: now,
      },
      tasks: [task],
      gates: [],
      messages: [],
      logs: new Map([[workerId, [{ at_ms: now, text: "Nhận việc: sửa lỗi CI" }]]]),
      todos: new Map([[workerId, ["Đọc log CI", "Sửa test lỗi", "Chạy lại test"]]]),
    });
    host.store.onWorkspaceTouched(workspace_id);
    return {
      session_id: session.session.session_id,
      run_id: runId,
      task_id: taskId,
      worker_id: workerId,
    };
  },
  "worktree.list": ({ workspace_id }, { host }) => {
    const state = stateOf(host.store);
    const items = [...state.worktrees.values()]
      .map((record) => worktreeView(host.store, record))
      .filter((entry) => workspace_id === undefined || entry.workspace_id === workspace_id)
      .sort((a, b) => b.created_ms - a.created_ms || a.worktree_id.localeCompare(b.worktree_id));
    return { items, generated_ms: host.store.now() };
  },
  "worktree.cleanup.preview": (params, { host }) => {
    const rules: WorktreeCleanupRules = {
      older_than_days: params.older_than_days ?? 0,
      states: params.states ?? ["leftover", "discarded"],
      ...(params.workspace_id !== undefined && { workspace_id: params.workspace_id }),
      include_dirty: params.include_dirty ?? false,
    };
    const state = stateOf(host.store);
    const now = host.store.now();
    const items: WorktreeCleanupEntry[] = [];
    let totalEligibleBytes = 0;
    for (const record of state.worktrees.values()) {
      const view = worktreeView(host.store, record);
      if (rules.workspace_id !== undefined && view.workspace_id !== rules.workspace_id) continue;
      const statesMatch = rules.states.includes(view.state);
      const oldEnough = view.age_ms >= rules.older_than_days * 86_400_000;
      const { keep_reason, eligible } = keepReason(view, rules.include_dirty);
      const canDelete = statesMatch && oldEnough && eligible;
      const entry: WorktreeCleanupEntry = {
        worktree_id: view.worktree_id,
        path: view.path,
        state: view.state,
        age_ms: view.age_ms,
        size_bytes: view.size_bytes,
        size_partial: view.size_partial,
        target_skipped: view.target_skipped,
        exists: view.exists,
        in_use: view.in_use,
        ...(view.workspace_id !== undefined && { workspace_id: view.workspace_id }),
        ...(view.run_id !== undefined && { run_id: view.run_id }),
        ...(view.orchestration_run_id !== undefined && {
          orchestration_run_id: view.orchestration_run_id,
        }),
        ...(view.task_id !== undefined && { task_id: view.task_id }),
        ...(view.worker_id !== undefined && { worker_id: view.worker_id }),
        ...(view.git !== undefined && { git: view.git }),
        eligible: canDelete,
        ...(canDelete ? {} : keep_reason !== undefined ? { keep_reason } : {}),
      };
      items.push(entry);
      if (canDelete) totalEligibleBytes += view.size_bytes;
    }
    items.sort((a, b) => b.age_ms - a.age_ms || a.worktree_id.localeCompare(b.worktree_id));
    return {
      generated_ms: now,
      rules,
      items,
      eligible_ids: items.filter((entry) => entry.eligible).map((entry) => entry.worktree_id),
      total_eligible_bytes: totalEligibleBytes,
    };
  },
  "worktree.cleanup.apply": ({ worktree_ids }, { host }): WorktreeCleanupApplyResult => {
    if (worktree_ids.length === 0) invalid("worktree_ids", "Cần ít nhất một worktree để xoá.");
    const state = stateOf(host.store);
    const result: WorktreeCleanupApplyResult = { deleted: [], kept: [], failed: [] };
    for (const worktreeId of worktree_ids) {
      const record = state.worktrees.get(worktreeId);
      if (!record) {
        result.failed.push({ worktree_id: worktreeId, error: "Không tìm thấy worktree." });
        continue;
      }
      const view = worktreeView(host.store, record);
      const { keep_reason, eligible } = keepReason(view, false);
      if (!eligible) {
        const reason: WorktreeKeepReason = keep_reason ?? "active_state";
        const git = view.git;
        result.kept.push({
          worktree_id: worktreeId,
          reason,
          ...(reason === "unmerged_commits" && git !== undefined && {
            detail: `${git.unmerged_commits} commit chưa gộp vào nhánh chính.`,
          }),
          ...(reason === "dirty" && { detail: "Có thay đổi chưa commit." }),
          ...(reason === "git_unknown" && { detail: "Không đọc được trạng thái Git." }),
          ...(git?.branch !== undefined && { branch: git.branch }),
          ...(git !== undefined && { head_sha: git.head_sha }),
          ...(git !== undefined && { unmerged_commits: git.unmerged_commits }),
          unmerged_subjects: git?.unmerged_subjects ?? [],
        });
        continue;
      }
      state.worktrees.delete(worktreeId);
      result.deleted.push(worktreeId);
    }
    return result;
  },
} satisfies Handlers;

function keepReason(
  view: WorktreeEntry,
  includeDirty: boolean,
): { keep_reason: WorktreeKeepReason | undefined; eligible: boolean } {
  if (view.in_use) return { keep_reason: "in_use", eligible: false };
  if (view.state === "creating" || view.state === "ready" || view.state === "merging") {
    return { keep_reason: "active_state", eligible: false };
  }
  if (view.exists && view.git === undefined) return { keep_reason: "git_unknown", eligible: false };
  if ((view.git?.unmerged_commits ?? 0) > 0) {
    return { keep_reason: "unmerged_commits", eligible: false };
  }
  if (view.git?.dirty === true && !includeDirty) {
    return { keep_reason: "dirty", eligible: false };
  }
  return { keep_reason: undefined, eligible: true };
}
