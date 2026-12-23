import type { Spec } from "../generated/types";
import { apiError } from "./fail";
import { seedAssistant } from "./ns/assistant";
import { seedMachines } from "./ns/vm";
import { DEFAULT_MODEL, FALLBACK_MODEL, MOCK_WORKSPACE_ID, type Store } from "./state";
import type { Script, Step, TurnRun } from "./turns";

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
  store.tokens += 4_700;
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

/** The newest conversation of the design: plan first, then work shared between workers. */
function seedRedesign(store: Store): void {
  const at = store.now() - 60_000;
  const record = store.addSession({
    workspace_id: MOCK_WORKSPACE_ID,
    model_ref: DEFAULT_MODEL,
    title: "Làm lại giao diện",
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
    store.tokens += 4_700;
  };
  const answer = (text: string) =>
    store.addItem(record, { type: "assistant_message", text, spoken: false }, true, turnId);
  const acted = (kind: "read" | "edit" | "agent", tool: string, title: string, target: string) =>
    store.addItem(
      record,
      {
        type: "tool_call",
        tool_call_id: store.id("call"),
        tool,
        title: `${title} ${target}`,
        kind,
        status: "completed",
        args_preview: target,
      },
      true,
      turnId,
    );

  ask("Tôi muốn bỏ thanh bên cũ, chỉ còn 5 trang. Lập kế hoạch trước, khoan sửa mã.", true);
  acted("read", "read_file", "Đọc", "src/app/AppShell.tsx");
  acted("read", "read_file", "Đọc", "README.md");
  acted("edit", "write_file", "Viết", "docs/khao-sat.md");
  acted("edit", "write_file", "Viết", "docs/ke-hoach.html");
  answer(
    "Kế hoạch có 4 bước, đang mở ở khung bên cạnh. Bước 3 phụ thuộc API v4 nên có thể phải chờ.\n\nBạn duyệt thì tôi bắt đầu dựng khung.",
  );
  ask("Duyệt. Chia cho worker làm song song nhé.");
  acted("agent", "dispatch", "Giao việc", "Khung trang và thanh bên");
  acted("agent", "dispatch", "Giao việc", "Khung chat và giọng nói");
  acted("agent", "dispatch", "Giao việc", "Cây thư mục và khung xem");
  acted("edit", "edit_file", "Sửa", "src/app/AppShell.tsx");
  acted("edit", "write_file", "Viết", "src/app/Rail.tsx");
  answer(
    "Bước 2 đang chạy với 3 worker. Có một việc cần bạn quyết định: worker cây thư mục muốn cài thêm một gói để kéo đổi độ rộng cột.",
  );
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
  title: "Đọc src/auth/session.ts",
  kind: "read",
  args: '{"path":"src/auth/session.ts"}',
  output: "export function refresh(token: string) {\n  return client.post('/refresh', { token });\n}",
} as const;

const TEST = {
  tool: "run_command",
  title: "Chạy test",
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

function* chat(run: TurnRun): Step {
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
    title: "Đẩy nhánh fix/login",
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
    title: "Tìm nơi gọi refresh",
    kind: "search",
    args: '{"query":"refresh("}',
    output: "src/auth/guard.ts:14\nsrc/api/client.ts:52\n",
  });
  todos(1);
  const child = run.store.addSession({
    workspace_id: run.record.session.workspace_id,
    model_ref: run.turn.model_ref,
    title: "Rà test phần đăng nhập",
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
    title: "Sửa src/auth/session.ts",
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
    title: "Tra nơi gọi refresh",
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
