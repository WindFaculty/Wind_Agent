import type {
  OrchestrationTask,
  OrchestrationWorker,
  OrchestrationWorkerState,
  Spec,
  WorkerPlace,
} from "../generated/types";
import { apiError } from "./fail";
import { seedAssistant } from "./ns/assistant";
import { seedChanges } from "./ns/change";
import { seedFiles } from "./ns/file";
import { seedGit } from "./ns/git";
import { seedModels } from "./ns/model";
import { seedSetting } from "./ns/setting";
import { seedUsage } from "./ns/usage";
import { seedMachines } from "./ns/vm";
import { seedWorkspaces } from "./ns/workspace";
import { DEFAULT_MODEL, FALLBACK_MODEL, MOCK_WORKSPACE_ID, type Store } from "./state";
import { textOf, type Script, type Step, type TurnRun } from "./turns";

/** Prompt the contract suite uses for a worker that reports a failed task. */
const WORKER_FAIL_PROMPT = "Giao việc nhập dữ liệu";

export type ScenarioName =
  | "chat"
  | "approval"
  | "provider_error"
  | "rate_limit"
  | "long_task"
  | "images"
  | "empty"
  | "many_sessions"
  | "service_down"
  | "flaky_connection";

// Sample data of the approved design: the project "Wind_Agent" and its conversations.
const TITLES = [
  "Sửa lỗi gateway tự chuyển",
  "Viết tài liệu cài đặt",
  "Khảo sát giao diện cũ",
  "Thêm xem trước tệp HTML",
  "Vì sao build release chậm hơn 2 phút?",
  "Rà soát cách xử lý token hết hạn",
];

const PNG_1X1 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

function seedHistory(store: Store, title: string, age: number): void {
  const at = store.now() - age;
  const record = store.addSession({
    workspace_id: MOCK_WORKSPACE_ID,
    model_ref: DEFAULT_MODEL,
    title,
    created_ms: at,
    updated_ms: at,
    last_turn_state: "completed",
  });
  const turnId = store.id("trn");
  record.turns.push({
    turn_id: turnId,
    session_id: record.session.session_id,
    state: "completed",
    model_ref: DEFAULT_MODEL,
    started_ms: at,
    finished_ms: at,
  });
  store.addItem(
    record,
    { type: "user_message", content: [{ type: "text", text: title }], origin: "user", spoken: false },
    true,
    turnId,
  );
  store.addItem(
    record,
    {
      type: "assistant_message",
      spoken: false,
      text: `Mình đã xem xong phần **${title.toLowerCase()}**. Thay đổi nằm trong \`src/\`, test đều qua.`,
    },
    true,
    turnId,
  );
}

interface SampleWorker {
  title: string;
  /** The session of the worker, the one the machines of `ns/vm.ts` work for. */
  sessionId?: string;
  runner: string;
  model: string;
  state: OrchestrationWorkerState;
  progress: number;
  place: WorkerPlace;
  spec: string;
  /** Minutes before now. */
  startedAgo?: number;
  finishedAgo?: number;
  calls: number;
  tokens: number;
  cost: string;
  files: string[];
  log: [minutesAgo: number, text: string][];
  todos: string[];
}

const VM1: WorkerPlace = { type: "vm", vm_id: "Máy ảo 1" };
const HOST: WorkerPlace = { type: "host" };

// The plan of the design: four steps and six workers, seen at 09:42 of its day.
const PLAN: [step: string, workers: SampleWorker[]][] = [
  [
    "Khảo sát giao diện cũ",
    [
      {
        title: "Khảo sát màn hình",
        sessionId: "ses_worker_a",
        runner: "acp:agy",
        model: "GLM-5.3",
        state: "succeeded",
        progress: 1,
        place: HOST,
        spec: "Liệt kê mọi màn hình đang có, đề xuất giữ hoặc bỏ, ghi vào docs/khao-sat.md.",
        startedAgo: 29,
        finishedAgo: 23,
        calls: 21,
        tokens: 182_000,
        cost: "0.10",
        files: ["docs/khao-sat.md"],
        log: [
          [29, "Đọc 44 file giao diện"],
          [25, "Viết bản khảo sát"],
          [23, "Agent chính đã kiểm tra và nhận"],
        ],
        todos: ["Đọc giao diện cũ", "Viết bản khảo sát"],
      },
    ],
  ],
  [
    "Dựng khung 5 trang",
    [
      {
        title: "Khung trang và thanh bên",
        sessionId: "ses_worker_b",
        runner: "codex",
        model: "GPT-6.3 Astra",
        state: "running",
        progress: 0.7,
        place: VM1,
        spec: "Dựng thanh trên cùng, thanh bên 5 trang và cơ chế chuyển trang. Không đụng tới phần chat.",
        startedAgo: 20,
        calls: 48,
        tokens: 341_000,
        cost: "1.90",
        files: ["src/app/AppShell.tsx", "src/app/Rail.tsx"],
        log: [
          [20, "Nhận việc"],
          [16, "Tạo Rail.tsx"],
          [8, "Chuyển trang chạy được, 6 test đạt"],
          [2, "Bắt đầu thay AppShell.tsx"],
        ],
        todos: ["Tạo thanh bên", "Chuyển trang", "Thay AppShell.tsx", "Sửa src/app/AppShell.tsx"],
      },
      {
        title: "Khung chat và giọng nói",
        sessionId: "ses_worker_c",
        runner: "acp:opencode",
        model: "DeepSeek V4.1 Flash",
        state: "running",
        progress: 0.45,
        place: VM1,
        spec: "Dựng khung chat, ô nhập và thanh cuộc gọi liên tục có bản chữ song song.",
        startedAgo: 19,
        calls: 63,
        tokens: 268_000,
        cost: "0.10",
        files: ["src/chat/Composer.tsx"],
        log: [
          [19, "Nhận việc"],
          [13, "Dựng danh sách tin nhắn"],
          [4, "Dựng thanh cuộc gọi"],
          [1, "Chạy 12 test, 2 test lỗi, đang sửa"],
        ],
        todos: ["Dựng tin nhắn", "Dựng thanh cuộc gọi", "Thử ô nhập trong trình duyệt", "Sửa test"],
      },
      {
        title: "Cây thư mục và khung xem",
        sessionId: "ses_worker_d",
        runner: "acp:opencode",
        model: "Muse Ember 1.1",
        state: "waiting_user",
        progress: 0.3,
        place: HOST,
        spec: "Dựng cây thư mục, mở file ở chế độ xem, hỗ trợ sửa, ghi chú và chia đôi màn hình.",
        startedAgo: 18,
        calls: 31,
        tokens: 154_000,
        cost: "0.00",
        files: [],
        log: [
          [18, "Nhận việc"],
          [11, "Cây thư mục chạy được"],
          [2, "Xin quyền cài react-resizable-panels"],
        ],
        todos: ["Cây thư mục", "Dựng tay nắm kéo cột", "Ghi chú", "Chia đôi màn hình"],
      },
    ],
  ],
  [
    "Nối dữ liệu thật",
    [
      {
        title: "Nối API v4",
        runner: "codex",
        model: "GPT-6.3 Astra",
        state: "queued",
        progress: 0,
        place: VM1,
        spec: "Thay dữ liệu mẫu bằng lệnh gọi API v4 thật cho cả 5 trang.",
        calls: 0,
        tokens: 0,
        cost: "0.00",
        files: [],
        log: [],
        todos: ["Nối trang Agent", "Nối trang Quản lý", "Nối các trang còn lại"],
      },
    ],
  ],
  [
    "Kiểm tra và sửa lỗi",
    [
      {
        title: "Kiểm tra toàn bộ",
        runner: "acp:agy",
        model: "GLM-5.3",
        state: "queued",
        progress: 0,
        place: { type: "vm", vm_id: "Máy ảo 2" },
        spec: "Chạy toàn bộ test, thử từng trang trên màn hình nhỏ và lớn, lập danh sách lỗi.",
        calls: 0,
        tokens: 0,
        cost: "0.00",
        files: [],
        log: [],
        todos: ["Chạy test", "Thử từng trang", "Lập danh sách lỗi"],
      },
    ],
  ],
];

const ACTIVITY: Partial<Record<OrchestrationWorkerState, string>> = {
  succeeded: "Đã nộp kết quả",
  running: "Đang làm",
  waiting_user: "Chờ bạn cho phép cài gói",
  queued: "Chờ tới lượt",
};

function seedOrchestration(store: Store, sessionId: string): void {
  const now = store.now();
  const ago = (minutes: number) => now - minutes * 60_000;
  const runId = store.id("orc");
  const tasks: OrchestrationTask[] = [];
  const logs = new Map<string, { at_ms: number; text: string }[]>();
  const todos = new Map<string, string[]>();
  const workers: OrchestrationWorker[] = [];
  let previous: string[] = [];

  for (const [title, samples] of PLAN) {
    const step = store.id("tsk");
    const base = { kind: "work" as const, state: "pending" as const, deps: previous };
    tasks.push({ ...base, task_id: step, title, spec: title, workers: [] });
    for (const sample of samples) {
      const worker: OrchestrationWorker = {
        worker_id: store.id("wrk"),
        task_id: store.id("tsk"),
        title: sample.title,
        runner: sample.runner,
        model_ref: { provider_id: "openrouter", model_id: sample.model },
        place: sample.place,
        state: sample.state,
        activity:
          sample.state === "running"
            ? (sample.todos[Math.floor(sample.progress * sample.todos.length)] as string)
            : (ACTIVITY[sample.state] as string),
        calls: sample.calls,
        usage: {
          input_tokens: sample.tokens,
          output_tokens: 0,
          reasoning_tokens: 0,
          cached_tokens: 0,
        },
        cost_usd: sample.cost,
        files: sample.files.map((path) => ({
          path,
          kind: "modified",
          added_lines: 40,
          removed_lines: 6,
        })),
        spec: sample.spec,
        ...(sample.sessionId !== undefined && { session_id: sample.sessionId }),
        ...(sample.startedAgo !== undefined && {
          started_ms: ago(sample.startedAgo),
          progress: sample.progress,
        }),
        ...(sample.finishedAgo !== undefined && { finished_ms: ago(sample.finishedAgo) }),
      };
      tasks.push({
        ...base,
        task_id: worker.task_id,
        parent_id: step,
        title: sample.title,
        spec: sample.spec,
        workers: [worker],
      });
      workers.push(worker);
      logs.set(
        worker.worker_id,
        sample.log.map(([minutes, text]) => ({ at_ms: ago(minutes), text })),
      );
      todos.set(worker.worker_id, sample.todos);
    }
    previous = [step];
  }

  const waiting = workers.find((worker) => worker.state === "waiting_user") as OrchestrationWorker;
  const asking = workers.find((worker) => worker.title === "Khung chat và giọng nói");
  const last = workers.at(-1) as OrchestrationWorker;
  store.plans.set(runId, {
    run: {
      run_id: runId,
      objective: "Làm lại giao diện Wind Agent",
      workspace_id: MOCK_WORKSPACE_ID,
      coordinator_session_id: sessionId,
      state: "running",
      created_ms: ago(30),
      updated_ms: ago(1),
    },
    tasks,
    gates: [
      {
        gate_id: store.id("gat"),
        task_id: last.task_id,
        question: "Kiểm tra trên màn hình nhỏ, màn hình lớn hay cả hai?",
        options: ["Cả hai", "Chỉ màn hình lớn"],
        state: "pending",
        created_ms: ago(20),
      },
    ],
    messages: [
      {
        message_id: store.id("msg"),
        ...(asking && { worker_id: asking.worker_id }),
        kind: "question",
        from: `agent:${asking?.worker_id}`,
        to: "@all",
        subject: "Nút trong thanh cuộc gọi",
        body: "Thanh cuộc gọi có cần nút tắt micro riêng không?",
        created_ms: ago(3),
      },
    ],
    plan_path: "docs/ke-hoach.html",
    logs,
    todos,
  });
  const session = store.record(sessionId).session;
  session.orchestration_run_id = runId;

  waiting.approval_id = store.requestApproval({
    category: "install_or_download",
    summary: "Cài gói react-resizable-panels để kéo đổi độ rộng cột.",
    command: "bun add react-resizable-panels",
    paths: ["package.json"],
    can_remember: true,
    source: {
      workspace_id: MOCK_WORKSPACE_ID,
      session_id: sessionId,
      orchestration_run_id: runId,
      worker_id: waiting.worker_id,
      label: waiting.title,
    },
  }).approval_id;
}

/** The newest conversation of the design: plan first, then work shared between workers. */
function seedRedesign(store: Store): void {
  const at = store.now() - 60_000;
  const record = store.addSession({
    workspace_id: MOCK_WORKSPACE_ID,
    model_ref: DEFAULT_MODEL,
    title: "Làm lại giao diện",
    mode: "orchestrate",
    created_ms: at,
    updated_ms: at,
    last_turn_state: "completed",
  });
  let turnId = "";
  const ask = (text: string, spoken = false) => {
    turnId = store.id("trn");
    record.turns.push({
      turn_id: turnId,
      session_id: record.session.session_id,
      state: "completed",
      model_ref: DEFAULT_MODEL,
      started_ms: at,
      finished_ms: at,
    });
    const content = [{ type: "text" as const, text }];
    store.addItem(record, { type: "user_message", content, origin: "user", spoken }, true, turnId);
  };
  const answer = (text: string) =>
    store.addItem(record, { type: "assistant_message", text, spoken: false }, true, turnId);
  const acted = (kind: "read" | "edit" | "agent", tool: string, target: string) =>
    store.addItem(
      record,
      {
        type: "tool_call",
        tool_call_id: store.id("call"),
        tool,
        title: target,
        kind,
        status: "completed",
        args_preview: target,
      },
      true,
      turnId,
    );

  ask("Tôi muốn bỏ thanh bên cũ, chỉ còn 5 trang. Lập kế hoạch trước, khoan sửa mã.", true);
  acted("read", "read_file", "src/app/AppShell.tsx");
  acted("read", "read_file", "README.md");
  acted("edit", "write_file", "docs/khao-sat.md");
  acted("edit", "write_file", "docs/ke-hoach.html");
  answer(
    "Kế hoạch có 4 bước, đang mở ở khung bên cạnh. Bước 3 phụ thuộc API v4 nên có thể phải chờ.\n\nBạn duyệt thì tôi bắt đầu dựng khung.",
  );
  ask("Duyệt. Chia cho worker làm song song nhé.");
  acted("agent", "dispatch", "Khung trang và thanh bên");
  acted("agent", "dispatch", "Khung chat và giọng nói");
  acted("agent", "dispatch", "Cây thư mục và khung xem");
  acted("edit", "edit_file", "src/app/AppShell.tsx");
  acted("edit", "write_file", "src/app/Rail.tsx");
  answer(
    "Bước 2 đang chạy với 3 worker. Có một việc cần bạn quyết định: worker cây thư mục muốn cài thêm một gói để kéo đổi độ rộng cột.",
  );
  seedOrchestration(store, record.session.session_id);
}

function seedPlanAndSpec(store: Store): void {
  const record = store.addSession({
    workspace_id: MOCK_WORKSPACE_ID,
    model_ref: DEFAULT_MODEL,
    title: "Lập kế hoạch thêm xuất báo cáo CSV",
    mode: "plan",
    created_ms: store.now() - 90_000,
    updated_ms: store.now() - 90_000,
  });
  store.addItem(record, {
    type: "plan",
    plan_id: "plan_csv",
    path: ".windagent/plans/xuat-csv.md",
    title: "Xuất báo cáo CSV",
    text: "1. Thêm endpoint `GET /reports.csv`\n2. Ghi theo luồng để không tốn bộ nhớ\n3. Viết test",
  });
  const spec: Spec = {
    spec_id: "spec_csv",
    requirements_path: "specs/xuat-csv/requirements.md",
    design_path: "specs/xuat-csv/design.md",
    tasks_path: "specs/xuat-csv/tasks.md",
    tasks: [
      { task_id: "1", title: "Định nghĩa cột", status: "done", blocked: false, depends_on: [] },
      { task_id: "2", title: "Endpoint xuất CSV", status: "pending", blocked: false, depends_on: ["1"] },
      { task_id: "3", title: "Test tích hợp", status: "pending", blocked: true, depends_on: ["2"] },
    ],
  };
  store.specs.set(spec.spec_id, spec);
}

export function seed(store: Store, scenario: ScenarioName): void {
  if (scenario === "empty") return;
  seedMachines(store);
  seedAssistant(store);
  TITLES.forEach((title, index) => seedHistory(store, title, (index + 1) * 3_600_000));
  seedRedesign(store);
  seedPlanAndSpec(store);
  seedModels(store);
  seedFiles(store);
  seedUsage(store);
  seedSetting(store);
  seedChanges(store);
  seedGit(store);
  // Last: its counts are read from the sessions and plans seeded above.
  seedWorkspaces(store);
  if (scenario === "many_sessions") {
    for (let index = store.sessions.size; index < 10_000; index++) {
      const at = store.now() - index * 600_000;
      store.addSession({
        workspace_id: MOCK_WORKSPACE_ID,
        model_ref: DEFAULT_MODEL,
        title: `${TITLES[index % TITLES.length]} (#${index})`,
        created_ms: at,
        updated_ms: at,
      });
    }
  }
  if (scenario === "approval") {
    store.requestApproval({
      category: "merge",
      summary: "Gộp kết quả lần chạy đêm qua vào nhánh main.",
      paths: ["src/orders/list.ts"],
      can_remember: false,
      source: { workspace_id: MOCK_WORKSPACE_ID, run_id: "run_nightly" },
    });
  }
  if (scenario === "images") {
    const record = store.addSession({
      workspace_id: MOCK_WORKSPACE_ID,
      model_ref: DEFAULT_MODEL,
      title: "Ảnh chụp lỗi giao diện",
      created_ms: store.now() - 1000,
      updated_ms: store.now() - 1000,
    });
    const bytes = Uint8Array.from(atob(PNG_1X1), (char) => char.charCodeAt(0));
    store.addItem(record, {
      type: "user_message",
      origin: "user",
      spoken: false,
      content: [
        { type: "text", text: "Nút Lưu bị che mất, xem ảnh này giúp mình." },
        {
          type: "image",
          media_type: "image/png",
          alt: "Ảnh chụp form bị che nút Lưu",
          source: { kind: "blob", blob_id: store.putBlob(bytes, true, "image/png") },
        },
      ],
    });
    store.addItem(record, {
      type: "assistant_message",
      spoken: false,
      text: "Thanh dưới cùng đang đè lên nút **Lưu**. Cần thêm `padding-bottom` cho form.",
    });
  }
}

const READ = {
  tool: "read_file",
  title: "src/auth/session.ts",
  kind: "read",
  args: '{"path":"src/auth/session.ts"}',
  output: "export function refresh(token: string) {\n  return client.post('/refresh', { token });\n}",
} as const;

const TEST = {
  tool: "run_command",
  title: "bun test",
  kind: "exec",
  args: "bun test src/auth",
  output: "12 pass\n0 fail\n",
  ms: 1200,
} as const;

function* finalAnswer(run: TurnRun, text: string): Step {
  yield* run.answer(text);
  while (run.steering.length > 0) {
    const request = run.steering.splice(0).join("; ");
    yield* run.answer(`Mình đổi hướng theo yêu cầu: **${request}**. Đã điều chỉnh xong.`);
  }
  run.modelCall("completed", {
    usage: { input_tokens: 4200, output_tokens: 380, reasoning_tokens: 120, cached_tokens: 3000 },
  });
}

function* workerFailureReport(run: TurnRun): Step {
  run.modelCall("running");
  yield* run.reasoning("Worker báo nhiệm vụ nhập dữ liệu không xong.");
  run.store.addItem(
    run.record,
    { type: "activity", kind: "orchestration", title: "Nhập dữ liệu bị lỗi", ok: false },
    true,
    run.turn.turn_id,
  );
  yield* finalAnswer(run, "Nhập dữ liệu bị lỗi. Mình sẽ xem lại tệp nguồn.");
}

function* chat(run: TurnRun): Step {
  const last = run.record.items.at(-1);
  const prompt = last?.body.type === "user_message" ? textOf(last.body.content) : "";
  if (prompt === WORKER_FAIL_PROMPT) {
    yield* workerFailureReport(run);
    return;
  }
  run.modelCall("running");
  yield* run.reasoning("Người dùng muốn kiểm tra phần đăng nhập. Mình đọc mã rồi chạy test.");
  yield* run.tool(READ);
  yield* run.tool(TEST);
  yield* finalAnswer(
    run,
    "Mình đã kiểm tra xong:\n\n- `refresh()` gọi đúng endpoint\n- **12 test** đều qua\n\n```ts\nawait refresh(token);\n```",
  );
}

function* approval(run: TurnRun): Step {
  run.modelCall("running");
  yield* run.reasoning("Cần đẩy nhánh lên remote, việc này phải xin phép.");
  const pushed = yield* run.tool({
    tool: "run_command",
    title: "fix/login",
    kind: "exec",
    args: "git push origin fix/login",
    output: "To origin\n * [new branch] fix/login -> fix/login\n",
    approval: {
      category: "git_remote_or_reset",
      summary: "Đẩy nhánh fix/login lên remote origin.",
      command: "git push origin fix/login",
    },
  });
  yield* finalAnswer(
    run,
    pushed ? "Đã đẩy nhánh `fix/login`. Bạn có thể mở pull request." : "Mình chưa đẩy gì lên remote.",
  );
}

function* providerError(run: TurnRun): Step {
  run.modelCall("running");
  yield 800;
  const message = "Provider trả lỗi 500 khi sinh câu trả lời.";
  run.modelCall("failed", { reason: message });
  run.fail(apiError("provider_error", message, { provider_id: run.turn.model_ref.provider_id }));
}

function* rateLimit(run: TurnRun): Step {
  const reason = "Provider đang giới hạn tốc độ.";
  for (let attempt = 1; attempt <= 3; attempt++) {
    run.modelCall("running", { attempt, max_attempts: 3 });
    yield 500;
    run.modelCall("retrying", { attempt, max_attempts: 3, retry_delay_ms: 2000, reason });
    yield 2000;
  }
  run.failover(FALLBACK_MODEL, "Chuyển model vì bị giới hạn tốc độ 3 lần liên tiếp.");
  yield* chat(run);
}

function* longTask(run: TurnRun): Step {
  const steps = ["Đọc mã hiện tại", "Nhờ sub-agent rà test", "Sửa mã", "Chạy lại test"];
  const todos = (done: number) =>
    run.store.setTodos(
      run.record,
      steps.map((text, index) => ({ text, done: index < done })),
    );
  run.modelCall("running");
  todos(0);
  yield* run.reasoning("Việc này gồm bốn bước, mình lập danh sách trước.");
  yield* run.tool(READ);
  yield* run.tool({
    tool: "search",
    title: "refresh",
    kind: "search",
    args: '{"query":"refresh("}',
    output: "src/auth/guard.ts:14\nsrc/api/client.ts:52\n",
  });
  todos(1);
  const child = run.store.addSession({
    workspace_id: run.record.session.workspace_id,
    model_ref: run.turn.model_ref,
    title: "test phần đăng nhập",
    parent_session_id: run.record.session.session_id,
  });
  const started = run.store.now();
  const task = {
    type: "subagent" as const,
    session_id: child.session.session_id,
    agent: "reviewer",
    task: "Rà test phần đăng nhập",
  };
  const item = run.store.addItem(
    run.record,
    { ...task, state: "running", started_ms: started },
    false,
    run.turn.turn_id,
  );
  yield 3000;
  run.store.addItem(child, {
    type: "assistant_message",
    spoken: false,
    text: "Thiếu test cho trường hợp token hết hạn.",
  });
  item.body = { ...task, state: "completed", started_ms: started, finished_ms: run.store.now() };
  item.complete = true;
  run.store.updateItem(run.record, item);
  todos(2);
  yield* run.tool({
    tool: "edit_file",
    title: "src/auth/session.ts",
    kind: "edit",
    args: '{"path":"src/auth/session.ts"}',
    output: "Đã sửa 1 tệp.",
  });
  run.store.addItem(
    run.record,
    {
      type: "change",
      change_id: run.store.id("chg"),
      files: [{ path: "src/auth/session.ts", kind: "modified", added_lines: 9, removed_lines: 2 }],
    },
    true,
    run.turn.turn_id,
  );
  run.store.addItem(
    run.record,
    { type: "checkpoint", checkpoint_id: run.store.id("ckp"), files_changed: 1 },
    true,
    run.turn.turn_id,
  );
  todos(3);
  yield* run.tool(TEST);
  todos(4);
  yield* finalAnswer(run, "Xong cả bốn bước. Mình đã xử lý token hết hạn và thêm test.");
}

function* images(run: TurnRun): Step {
  run.modelCall("running");
  yield* run.reasoning("Mình xem ảnh đính kèm.");
  yield* finalAnswer(run, "Trong ảnh, thanh công cụ che mất nút **Lưu**. Mình đề xuất sửa CSS của form.");
}

function* serviceDown(run: TurnRun): Step {
  run.modelCall("running");
  yield* run.reasoning("Mình tra bản đồ mã để tìm nơi gọi.");
  run.store.setService("code", "failed", "Dịch vụ phân tích mã vừa dừng đột ngột.");
  const map = {
    tool: "code_graph",
    title: "refresh",
    kind: "search",
    args: '{"symbol":"refresh"}',
  } as const;
  try {
    yield* run.tool({ ...map, status: "failed", output: "Dịch vụ phân tích mã không phản hồi." });
    run.store.setService("code", "restarting", "Đang khởi động lại.");
    yield 3000;
  } finally {
    // The service comes back even when the turn is cancelled meanwhile.
    run.store.setService("code", "ready");
  }
  yield* run.tool({ ...map, output: "src/auth/guard.ts:14" });
  yield* finalAnswer(run, "Dịch vụ phân tích mã đã hồi phục. `refresh` được gọi ở `guard.ts`.");
}

function* flaky(run: TurnRun): Step {
  run.modelCall("running");
  yield* run.reasoning("Mình đọc mã trước.");
  yield* run.tool(READ);
  run.hooks.disconnectOnce();
  yield* run.tool(TEST);
  yield* finalAnswer(run, "Test đều qua. Nếu kết nối có đứt giữa chừng, lịch sử vẫn đầy đủ.");
}

export const SCRIPTS: Record<ScenarioName, Script> = {
  chat,
  approval,
  provider_error: providerError,
  rate_limit: rateLimit,
  long_task: longTask,
  images,
  empty: chat,
  many_sessions: chat,
  service_down: serviceDown,
  flaky_connection: flaky,
};
