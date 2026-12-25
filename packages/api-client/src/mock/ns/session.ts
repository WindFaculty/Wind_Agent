import type { Spec } from "../../generated/types";
import { fail, invalid } from "../fail";
import { newestFirst, pageSize } from "../page";
import type { Handlers, MockHost } from "../server";
import { MOCK_WORKSPACE_ID, type SessionRecord } from "../state";

function idle(record: SessionRecord): SessionRecord {
  const turnId = record.session.active_turn_id;
  if (turnId) fail("invalid_state", "Phiên đang chạy một lượt.", { turn_id: turnId });
  return record;
}

function findSpec(host: MockHost, workspaceId: string, specId: string): Spec {
  const spec = host.store.specs.get(specId);
  if (!spec || workspaceId !== MOCK_WORKSPACE_ID) fail("not_found", "Không tìm thấy spec.");
  return spec;
}

export const sessionHandlers = {
  "session.create": (params, { host }) => {
    if (!params.workspace_id) invalid("workspace_id", "Thiếu workspace.");
    const vmDown = params.execution === "vm" && host.store.services.get("vm")?.state !== "ready";
    const execution = vmDown ? "host" : (params.execution ?? "host");
    const { session } = host.store.addSession({
      workspace_id: params.workspace_id,
      model_ref: params.model_ref,
      mode: params.mode ?? "normal",
      execution,
      permission: params.permission ?? "ask_risky",
      ...(params.max_workers !== undefined && { max_workers: params.max_workers }),
      ...(params.title !== undefined && { title: params.title }),
    });
    return {
      session,
      ...(vmDown && { fallback_reason: "Máy ảo không khởi động được nên hội thoại chạy trên máy của bạn." }),
    };
  },
  "session.list": (params, { host }) => {
    const query = params.query?.toLocaleLowerCase("vi");
    const matches = [...host.store.sessions.values()]
      .map((record) => record.session)
      .filter(
        (session) =>
          session.workspace_id === params.workspace_id &&
          !session.parent_session_id &&
          (!query || session.title?.toLocaleLowerCase("vi").includes(query)),
      );
    return {
      ...newestFirst(matches, (session) => [session.updated_ms, session.session_id], params),
      watermark: host.bus.watermark("sessions"),
    };
  },
  "session.get": (params, { host }) => {
    const record = host.store.record(params.session_id);
    let end = record.items.length;
    if (params.cursor !== undefined) {
      end = record.items.findIndex((item) => item.item_id === params.cursor);
      if (end < 0) invalid("cursor", "Cursor không hợp lệ.");
    }
    const start = Math.max(0, end - pageSize(params.limit));
    const items = record.items.slice(start, end);
    const turnIds = new Set(items.map((item) => item.turn_id));
    return {
      session: record.session,
      items,
      turns: record.turns.filter((turn) => turnIds.has(turn.turn_id)),
      todos: record.todos,
      ...(start > 0 && { next_cursor: (items[0] as (typeof items)[number]).item_id }),
      watermark: host.bus.watermark(`session:${params.session_id}`),
    };
  },
  "session.resume": ({ session_id, turn_id }, { host }) => ({
    turn: host.turns.resume(host.store.record(session_id), turn_id),
  }),
  "session.compact": ({ session_id }, { host }) => {
    const record = idle(host.store.record(session_id));
    const job_id = host.jobs.start("session.compact", "Thu gọn ngữ cảnh", () => {
      host.store.addItem(record, { type: "compaction", tokens_before: 96_000, tokens_after: 18_000 });
      return { tokens_before: 96_000, tokens_after: 18_000 };
    });
    return { job_id };
  },
  "session.delete": ({ session_id }, { host }) => {
    const record = host.store.record(session_id);
    const turnId = record.session.active_turn_id;
    if (turnId) host.turns.runs.get(turnId)?.cancel();
    host.store.deleteSession(record);
    return {};
  },
  "session.rename": ({ session_id, title }, { host }) => {
    if (!title?.trim()) invalid("title", "Tên phiên không được để trống.");
    return host.store.updateSession(host.store.record(session_id), (session) => {
      session.title = title.trim();
    });
  },
  "session.mode.set": ({ session_id, mode }, { host }) =>
    host.store.updateSession(host.store.record(session_id), (session) => {
      session.mode = mode;
    }),
  "session.config.set": ({ session_id, model_ref, permission, max_workers }, { host }) => {
    if (max_workers !== undefined && max_workers < 1) {
      invalid("max_workers", "Số worker phải từ 1 trở lên.");
    }
    return host.store.updateSession(host.store.record(session_id), (session) => {
      if (model_ref) session.model_ref = model_ref;
      if (permission) session.permission = permission;
      if (max_workers !== undefined) session.max_workers = max_workers;
    });
  },
  "plan.execute": (params, { host }) => {
    const source = host.store.record(params.session_id);
    const item = source.items.find(
      (entry) => entry.body.type === "plan" && entry.body.plan_id === params.id,
    );
    let request: string;
    if (params.kind === "plan") {
      if (item?.body.type !== "plan") fail("not_found", "Không tìm thấy kế hoạch.");
      request = `Thực hiện kế hoạch: ${item.body.title ?? item.body.path}`;
    } else {
      const spec = findSpec(host, source.session.workspace_id, params.id);
      if (params.task_id && !spec.tasks.some((task) => task.task_id === params.task_id)) {
        fail("not_found", "Không tìm thấy việc trong spec.");
      }
      request = `Thực hiện spec ${params.id}${params.task_id ? `, việc ${params.task_id}` : ""}`;
    }
    host.turns.ensureFree(source.session.workspace_id);
    const target =
      params.place === "here"
        ? source
        : host.store.addSession({
            workspace_id: source.session.workspace_id,
            model_ref: source.session.model_ref,
          });
    const turn = host.turns.start(target, [{ type: "text", text: request }]);
    if (params.kind === "plan" && item?.body.type === "plan") {
      item.body.executed_in = target.session.session_id;
      host.store.updateItem(source, item);
    }
    return { session: target.session, turn };
  },
  "spec.get": ({ workspace_id, spec_id }, { host }) => findSpec(host, workspace_id, spec_id),
  "spec.task.update": ({ workspace_id, spec_id, task_id, status }, { host }) => {
    const spec = findSpec(host, workspace_id, spec_id);
    const task = spec.tasks.find((entry) => entry.task_id === task_id);
    if (!task) fail("not_found", "Không tìm thấy việc trong spec.");
    task.status = status;
    const done = new Set(spec.tasks.filter((t) => t.status === "done").map((t) => t.task_id));
    for (const entry of spec.tasks) entry.blocked = !entry.depends_on.every((id) => done.has(id));
    for (const { session } of host.store.sessions.values()) {
      if (session.workspace_id === workspace_id && session.mode === "plan") {
        host.bus.publish(`session:${session.session_id}`, { type: "spec.updated", data: spec });
      }
    }
    return spec;
  },
} satisfies Handlers;
