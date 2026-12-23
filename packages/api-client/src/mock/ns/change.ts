/**
 * Change sets, review notes and checkpoints. A change set keeps the content
 * before and after each file, so `change.diff.get` builds a unified diff and
 * reading it never depends on what the file looks like now. Reviews and notes
 * are published on `workspace:<id>` as whole objects.
 */
import type {
  Change,
  ChangeFile,
  ChangeHunk,
  ChangeNote,
  ChangeReviewResult,
  ChangeSource,
  ChangeSummary,
  Checkpoint,
  CheckpointKind,
  FileChange,
  FileChangeKind,
  NoteAnchor,
  ReviewState,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import { newestFirst } from "../page";
import type { Handlers, MockHost } from "../server";
import { MOCK_WORKSPACE_ID, type Store } from "../state";
import { readFileContent, removeFileContent, restoreFileContent } from "./file";
import { workspaceExists } from "./workspace";

interface ChangeRecord {
  change: Change;
  diffs: Map<string, string>;
  before: Map<string, string | null>;
  after: Map<string, string | null>;
}

interface CheckpointRecord {
  workspace_id: string;
  checkpoint: Checkpoint;
  files: FileChange[];
  /** Contents to put back when files are restored. */
  snapshot: Record<string, string>;
  partner_id?: string;
  /** Conversation position kept after a rewind to this checkpoint. */
  seq: number;
}

interface ChangeState {
  changes: Map<string, ChangeRecord>;
  notes: Map<string, ChangeNote>;
  checkpoints: Map<string, CheckpointRecord>;
  /** How many entries of `store.fileWrites` were turned into change sets. */
  convertedWrites: number;
}

const states = new WeakMap<Store, ChangeState>();

function stateOf(store: Store): ChangeState {
  let state = states.get(store);
  if (!state) {
    state = { changes: new Map(), notes: new Map(), checkpoints: new Map(), convertedWrites: 0 };
    states.set(store, state);
  }
  return state;
}

interface Op {
  sign: " " | "-" | "+";
  text: string;
  oldLine: number;
  newLine: number;
}

function diffOps(before: string, after: string): Op[] {
  const left = before.split("\n");
  const right = after.split("\n");
  const n = left.length;
  const m = right.length;
  const cell = (i: number, j: number): number => dp[i]?.[j] ?? 0;
  const dp: Uint16Array[] = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      const row = dp[i] as Uint16Array;
      row[j] =
        left[i] === right[j]
          ? cell(i + 1, j + 1) + 1
          : Math.max(cell(i + 1, j), cell(i, j + 1));
    }
  }
  const ops: Op[] = [];
  let i = 0;
  let j = 0;
  let oldLine = 1;
  let newLine = 1;
  while (i < n && j < m) {
    if (left[i] === right[j]) {
      ops.push({ sign: " ", text: left[i] as string, oldLine: oldLine++, newLine: newLine++ });
      i++;
      j++;
    } else if (cell(i + 1, j) >= cell(i, j + 1)) {
      ops.push({ sign: "-", text: left[i] as string, oldLine: oldLine++, newLine });
      i++;
    } else {
      ops.push({ sign: "+", text: right[j] as string, oldLine, newLine: newLine++ });
      j++;
    }
  }
  while (i < n) ops.push({ sign: "-", text: left[i++] as string, oldLine: oldLine++, newLine });
  while (j < m) ops.push({ sign: "+", text: right[j++] as string, oldLine, newLine: newLine++ });
  return ops;
}

function allLines(text: string, sign: "-" | "+"): Op[] {
  return text.split("\n").map((line, index) =>
    sign === "-"
      ? { sign, text: line, oldLine: index + 1, newLine: 0 }
      : { sign, text: line, oldLine: 0, newLine: index + 1 },
  );
}

interface HunkBuild {
  hunks: ChangeHunk[];
  added: number;
  removed: number;
  unified: string;
}

function buildHunks(path: string, ops: Op[], nextId: () => string): HunkBuild {
  const added = ops.filter((op) => op.sign === "+").length;
  const removed = ops.filter((op) => op.sign === "-").length;
  const changed: number[] = [];
  ops.forEach((op, index) => {
    if (op.sign !== " ") changed.push(index);
  });
  const hunks: ChangeHunk[] = [];
  const unified = [`--- a/${path}`, `+++ b/${path}`];
  let withContext = 0;
  while (withContext < changed.length) {
    const first = changed[withContext] as number;
    let last = first;
    while (
      withContext + 1 < changed.length &&
      (changed[withContext + 1] as number) - last <= 4
    ) {
      withContext++;
      last = changed[withContext] as number;
    }
    const slice = ops.slice(Math.max(0, first - 2), Math.min(ops.length, last + 3));
    const oldOps = slice.filter((op) => op.sign !== "+");
    const newOps = slice.filter((op) => op.sign !== "-");
    const previewLines = slice.map((op) => `${op.sign}${op.text}`);
    hunks.push({
      hunk_id: nextId(),
      old_start: oldOps[0]?.oldLine ?? 0,
      old_lines: oldOps.length,
      new_start: newOps[0]?.newLine ?? 0,
      new_lines: newOps.length,
      preview: previewLines.slice(0, 12).join("\n").slice(0, 400),
      review_state: "unreviewed",
    });
    const lastHunk = hunks[hunks.length - 1] as ChangeHunk;
    unified.push(
      `@@ -${lastHunk.old_start},${lastHunk.old_lines} +${lastHunk.new_start},${lastHunk.new_lines} @@`,
      ...previewLines,
    );
    withContext++;
  }
  return { hunks, added, removed, unified: `${unified.join("\n")}\n` };
}

function buildFile(
  store: Store,
  path: string,
  kind: FileChangeKind,
  before: string | null,
  after: string | null,
  oldPath: string | undefined,
): { file: ChangeFile; diff: string } {
  const ops =
    before === null
      ? allLines(after ?? "", "+")
      : after === null
        ? allLines(before, "-")
        : diffOps(before, after);
  const { hunks, added, removed, unified } = buildHunks(path, ops, () => store.id("hnk"));
  const file: ChangeFile = {
    path,
    kind,
    ...(oldPath !== undefined && { old_path: oldPath }),
    review_state: "unreviewed",
    added_lines: added,
    removed_lines: removed,
    hunks,
    binary: false,
    ...(before !== null && { before: store.putText(before) }),
    ...(after !== null && { after: store.putText(after) }),
  };
  return { file, diff: unified };
}

function aggregate(files: ChangeFile[]): ReviewState {
  const states = files.map((file) => file.review_state);
  if (states.includes("conflict")) return "conflict";
  if (states.length > 0 && states.every((state) => state === "reverted")) return "reverted";
  if (states.length > 0 && states.every((state) => state === "kept")) return "kept";
  if (states.every((state) => state === "unreviewed")) return "unreviewed";
  return "partial";
}

function summaryOf(record: ChangeRecord): ChangeSummary {
  const { change } = record;
  const files: FileChange[] = change.files.map((file) => ({
    path: file.path,
    kind: file.kind,
    ...(file.old_path !== undefined && { old_path: file.old_path }),
    added_lines: file.added_lines,
    removed_lines: file.removed_lines,
  }));
  return {
    change_id: change.change_id,
    workspace_id: change.workspace_id,
    ...(change.session_id !== undefined && { session_id: change.session_id }),
    ...(change.turn_id !== undefined && { turn_id: change.turn_id }),
    ...(change.tool_call_id !== undefined && { tool_call_id: change.tool_call_id }),
    source: change.source,
    review_state: change.review_state,
    files,
    added_lines: change.files.reduce((sum, file) => sum + file.added_lines, 0),
    removed_lines: change.files.reduce((sum, file) => sum + file.removed_lines, 0),
    created_ms: change.created_ms,
  };
}

function addRecord(store: Store, state: ChangeState, record: ChangeRecord): void {
  state.changes.set(record.change.change_id, record);
  void store;
}

/** Saves made with `file.write` become change sets the first time a change is read. */
function ensureWrites(store: Store): void {
  const state = stateOf(store);
  while (state.convertedWrites < store.fileWrites.length) {
    const write = store.fileWrites[state.convertedWrites] as (typeof store.fileWrites)[number];
    state.convertedWrites++;
    const before = write.before ?? null;
    const built = buildFile(
      store,
      write.path,
      before === null ? "created" : "modified",
      before,
      write.after,
      undefined,
    );
    const change: Change = {
      change_id: write.change_id,
      workspace_id: write.workspace_id,
      source: "user",
      review_state: "unreviewed",
      created_ms: write.created_ms,
      files: [built.file],
    };
    const record: ChangeRecord = {
      change,
      diffs: new Map([[write.path, built.diff]]),
      before: new Map([[write.path, before]]),
      after: new Map([[write.path, write.after]]),
    };
    addRecord(store, state, record);
  }
}

/** Finds a stored change, or builds one from a history item that has no stored content. */
function findChange(host: MockHost, changeId: string): ChangeRecord {
  ensureWrites(host.store);
  const state = stateOf(host.store);
  const existing = state.changes.get(changeId);
  if (existing) return existing;
  for (const session of host.store.sessions.values()) {
    for (const item of session.items) {
      if (item.body.type !== "change" || item.body.change_id !== changeId) continue;
      const { body } = item;
      const files: ChangeFile[] = [];
      const diffs = new Map<string, string>();
      for (const fileChange of body.files) {
        const marker = `@@ -1,${Math.max(1, fileChange.removed_lines)} +1,${Math.max(1, fileChange.added_lines)} @@`;
        const removed = Array.from(
          { length: Math.min(fileChange.removed_lines, 6) },
          (_, at) => `- (dòng cũ ${at + 1})`,
        );
        const added = Array.from(
          { length: Math.min(fileChange.added_lines, 6) },
          (_, at) => `+ (dòng mới ${at + 1})`,
        );
        const preview = [
          `--- a/${fileChange.path}`,
          `+++ b/${fileChange.path}`,
          marker,
          ...removed,
          ...added,
        ];
        diffs.set(fileChange.path, `${preview.join("\n")}\n`);
        files.push({
          path: fileChange.path,
          kind: fileChange.kind,
          ...(fileChange.old_path !== undefined && { old_path: fileChange.old_path }),
          review_state: "unreviewed",
          added_lines: fileChange.added_lines,
          removed_lines: fileChange.removed_lines,
          hunks: [
            {
              hunk_id: host.store.id("hnk"),
              old_start: fileChange.kind === "created" ? 0 : 1,
              old_lines: fileChange.removed_lines,
              new_start: fileChange.kind === "deleted" ? 0 : 1,
              new_lines: fileChange.added_lines,
              preview: [...removed, ...added].join("\n").slice(0, 400),
              review_state: "unreviewed",
            },
          ],
          binary: false,
        });
      }
      const change: Change = {
        change_id: changeId,
        workspace_id: session.session.workspace_id,
        session_id: session.session.session_id,
        ...(item.turn_id !== undefined && { turn_id: item.turn_id }),
        source: "agent",
        review_state: "unreviewed",
        created_ms: item.created_ms ?? host.store.now(),
        files,
      };
      const record: ChangeRecord = { change, diffs, before: new Map(), after: new Map() };
      addRecord(host.store, state, record);
      return record;
    }
  }
  fail("not_found", "Không tìm thấy thay đổi.");
}

function linesOf(text: string): number {
  return text.split("\n").length;
}

function seedChangeSet(
  store: Store,
  state: ChangeState,
  fields: {
    session_id?: string;
    turn_id?: string;
    source: ChangeSource;
    created_ms: number;
    model_ref?: { provider_id: string; model_id: string };
    entries: {
      path: string;
      kind: FileChangeKind;
      old_path?: string;
      before: string | null;
      after: string | null;
    }[];
  },
): ChangeRecord {
  const files: ChangeFile[] = [];
  const diffs = new Map<string, string>();
  const before = new Map<string, string | null>();
  const after = new Map<string, string | null>();
  for (const entry of fields.entries) {
    const built = buildFile(store, entry.path, entry.kind, entry.before, entry.after, entry.old_path);
    files.push(built.file);
    diffs.set(entry.path, built.diff);
    before.set(entry.path, entry.before);
    after.set(entry.path, entry.after);
  }
  const change: Change = {
    change_id: store.id("chg"),
    workspace_id: MOCK_WORKSPACE_ID,
    ...(fields.session_id !== undefined && { session_id: fields.session_id }),
    ...(fields.turn_id !== undefined && { turn_id: fields.turn_id }),
    source: fields.source,
    review_state: "unreviewed",
    created_ms: fields.created_ms,
    ...(fields.model_ref !== undefined && { model_ref: fields.model_ref }),
    files,
  };
  const record: ChangeRecord = { change, diffs, before, after };
  addRecord(store, state, record);
  return record;
}

export function seedChanges(store: Store): void {
  const state = stateOf(store);
  const now = store.now();
  const design = [...store.sessions.values()].find(
    (record) => record.session.title === "Làm lại giao diện",
  );
  const sessionId = design?.session.session_id ?? "ses_mau";
  const turns = design?.turns ?? [];
  const khaoSat = readFileContent(store, MOCK_WORKSPACE_ID, "docs/khao-sat.md") ?? "";
  const keHoach = readFileContent(store, MOCK_WORKSPACE_ID, "docs/ke-hoach.html") ?? "";
  const appShell = readFileContent(store, MOCK_WORKSPACE_ID, "src/app/AppShell.tsx") ?? "";
  const rail = readFileContent(store, MOCK_WORKSPACE_ID, "src/app/Rail.tsx") ?? "";

  seedChangeSet(store, state, {
    session_id: sessionId,
    ...(turns[0] !== undefined && { turn_id: turns[0].turn_id }),
    source: "agent",
    created_ms: now - 55_000,
    model_ref: { provider_id: "anthropic", model_id: "claude-opus-5-6" },
    entries: [
      {
        path: "docs/khao-sat.md",
        kind: "modified",
        before: khaoSat.replace(
          "## Bỏ\n\n- Thanh bên 11 mục, gộp còn 5 trang: Thư mục, Agent, Quản lý, Máy ảo, Gateway\n",
          "",
        ),
        after: khaoSat,
      },
      { path: "docs/ke-hoach.html", kind: "created", before: null, after: keHoach },
    ],
  });
  seedChangeSet(store, state, {
    session_id: sessionId,
    ...(turns[1] !== undefined && { turn_id: turns[1].turn_id }),
    source: "agent",
    created_ms: now - 50_000,
    model_ref: { provider_id: "openai", model_id: "gpt-6.3-astra" },
    entries: [
      {
        path: "src/app/AppShell.tsx",
        kind: "modified",
        before: appShell.replace('      <TopBar />\n', ""),
        after: appShell,
      },
      {
        path: "src/app/Rail.tsx",
        kind: "modified",
        before: rail.replace('  const page = usePage();\n', ""),
        after: rail,
      },
    ],
  });

  const first = [...state.changes.values()][0] as ChangeRecord;
  state.notes.set("note_000001", {
    note_id: "note_000001",
    workspace_id: MOCK_WORKSPACE_ID,
    change_id: first.change.change_id,
    path: "docs/khao-sat.md",
    anchor: { kind: "line", range: { start_line: 1, end_line: 1 } },
    body: "Tiêu đề nên nói rõ đây là bản khảo sát giao diện cũ.",
    resolved: false,
    outdated: false,
    revision: 1,
    created_ms: now - 40_000,
    updated_ms: now - 40_000,
  });
  state.notes.set("note_000002", {
    note_id: "note_000002",
    workspace_id: MOCK_WORKSPACE_ID,
    path: "web/index.html",
    anchor: {
      kind: "quote",
      quote: {
        exact: "Giao việc bằng lời, xem kết quả ngay",
        suffix: " Bạn nói điều mình cần.",
        selector: "h1",
      },
    },
    body: "Câu này dài, rút còn một ý.",
    resolved: false,
    outdated: false,
    revision: 1,
    created_ms: now - 20_000,
    updated_ms: now - 20_000,
  });
  state.notes.set("note_000003", {
    note_id: "note_000003",
    workspace_id: MOCK_WORKSPACE_ID,
    path: "docs/ke-hoach.html",
    anchor: {
      kind: "quote",
      quote: { exact: "Thay giao diện 11 mục bằng 5 trang", selector: "p" },
    },
    body: "Đã kiểm tra với kế hoạch mới.",
    resolved: true,
    outdated: false,
    revision: 1,
    created_ms: now - 10_000,
    updated_ms: now - 5_000,
  });

  const khaoBefore = (first.before.get("docs/khao-sat.md") ?? khaoSat) as string;
  const addCheckpoint = (
    kind: CheckpointKind,
    turn_id: string,
    created_ms: number,
    files: FileChange[],
    snapshot: Record<string, string>,
    seq: number,
    partner_id?: string,
  ): CheckpointRecord => {
    const checkpoint: Checkpoint = {
      checkpoint_id: store.id("ckp"),
      session_id: sessionId,
      turn_id,
      kind,
      created_ms,
      files_changed: files.length,
      ignored_skipped: 1,
    };
    const record: CheckpointRecord = {
      workspace_id: MOCK_WORKSPACE_ID,
      checkpoint,
      files,
      snapshot,
      seq,
      ...(partner_id !== undefined && { partner_id }),
    };
    state.checkpoints.set(checkpoint.checkpoint_id, record);
    return record;
  };
  const turnOne = turns[0]?.turn_id ?? store.id("trn");
  const turnTwo = turns[1]?.turn_id ?? turnOne;
  const changedFiles: FileChange[] = [
    { path: "docs/khao-sat.md", kind: "modified", added_lines: 4, removed_lines: 0 },
    { path: "docs/ke-hoach.html", kind: "created", added_lines: linesOf(keHoach), removed_lines: 0 },
  ];
  const start = addCheckpoint("turn_start", turnOne, now - 56_000, [], { "docs/khao-sat.md": khaoBefore }, 2);
  addCheckpoint(
    "turn_end",
    turnOne,
    now - 54_000,
    changedFiles,
    { "docs/khao-sat.md": khaoBefore },
    4,
    start.checkpoint.checkpoint_id,
  );
  addCheckpoint(
    "rescue",
    turnTwo,
    now - 48_000,
    [{ path: "src/app/AppShell.tsx", kind: "modified", added_lines: 1, removed_lines: 0 }],
    { "src/app/AppShell.tsx": appShell.replace('      <TopBar />\n', "") },
    6,
  );
}

function checkpointList(host: MockHost, workspaceId: string): Checkpoint[] {
  const items: Checkpoint[] = [];
  for (const record of stateOf(host.store).checkpoints.values()) {
    if (record.workspace_id === workspaceId) items.push(record.checkpoint);
  }
  // Checkpoints made by turns that were not seeded show up from the history.
  for (const session of host.store.sessions.values()) {
    if (session.session.workspace_id !== workspaceId) continue;
    for (const item of session.items) {
      if (item.body.type !== "checkpoint") continue;
      const body = item.body;
      if (items.some((entry) => entry.checkpoint_id === body.checkpoint_id)) continue;
      items.push({
        checkpoint_id: body.checkpoint_id,
        session_id: session.session.session_id,
        turn_id: item.turn_id ?? session.turns[0]?.turn_id ?? "",
        kind: "turn_end",
        created_ms: item.created_ms ?? host.store.now(),
        files_changed: body.files_changed,
        ignored_skipped: 0,
      });
    }
  }
  return items.sort((a, b) => b.created_ms - a.created_ms || a.checkpoint_id.localeCompare(b.checkpoint_id));
}

export const changeHandlers = {
  "change.list": (params, { host }) => {
    if (!workspaceExists(host.store, params.workspace_id)) {
      fail("not_found", "Không tìm thấy workspace.");
    }
    ensureWrites(host.store);
    const state = stateOf(host.store);
    const records = [...state.changes.values()].filter(
      (record) =>
        record.change.workspace_id === params.workspace_id &&
        (params.session_id === undefined || record.change.session_id === params.session_id) &&
        (params.turn_id === undefined || record.change.turn_id === params.turn_id) &&
        (params.review_state === undefined || record.change.review_state === params.review_state),
    );
    const page = newestFirst(
      records.map((record) => summaryOf(record)),
      (summary) => [summary.created_ms, summary.change_id],
      params,
    );
    return {
      items: page.items,
      ...(page.next_cursor !== undefined && { next_cursor: page.next_cursor }),
      watermark: host.bus.watermark(`workspace:${params.workspace_id}`),
    };
  },
  "change.get": ({ change_id, path }, { host }) => {
    const record = findChange(host, change_id);
    if (path === undefined) return record.change;
    const files = record.change.files.filter(
      (file) => file.path === path || file.old_path === path,
    );
    if (files.length === 0) fail("not_found", "Không tìm thấy tệp trong thay đổi này.", { path });
    return { ...record.change, files };
  },
  "change.diff.get": ({ change_id, path }, { host }) => {
    const record = findChange(host, change_id);
    const file =
      record.change.files.find((entry) => entry.path === path) ??
      record.change.files.find((entry) => entry.old_path === path);
    if (!file) fail("not_found", "Không tìm thấy tệp trong thay đổi này.", { path });
    const diff = record.diffs.get(file.path) ?? "";
    return { diff: host.store.putText(diff), binary: file.binary };
  },
  "change.review": (params, { host }): ChangeReviewResult => {
    if (params.change_id === undefined && params.turn_id === undefined) {
      invalid("change_id", "Cần change_id hoặc turn_id.");
    }
    ensureWrites(host.store);
    const state = stateOf(host.store);
    const affected: ChangeRecord[] = [];
    if (params.change_id !== undefined) {
      affected.push(findChange(host, params.change_id));
    } else {
      for (const record of state.changes.values()) {
        if (record.change.turn_id === params.turn_id) affected.push(record);
      }
      if (affected.length === 0) fail("not_found", "Không tìm thấy thay đổi của lượt này.");
    }
    const target = params.target;
    const nextState: ReviewState = params.action === "keep" ? "kept" : "reverted";
    const reverted: string[] = [];
    for (const record of affected) {
      const revertFiles: ChangeFile[] = [];
      for (const file of record.change.files) {
        if (target.kind === "hunks") {
          let touched = false;
          for (const hunk of file.hunks) {
            if (!target.hunk_ids.includes(hunk.hunk_id)) continue;
            hunk.review_state = nextState;
            touched = true;
          }
          if (!touched) continue;
          const states = file.hunks.map((hunk) => hunk.review_state);
          file.review_state = states.every((entry) => entry === "kept")
            ? "kept"
            : states.every((entry) => entry === "reverted")
              ? "reverted"
              : "partial";
          continue;
        }
        const matches =
          target.kind === "all" ||
          target.paths.some((path) => path === file.path || path === file.old_path);
        if (!matches) continue;
        file.review_state = nextState;
        for (const hunk of file.hunks) hunk.review_state = nextState;
        if (params.action === "revert") {
          reverted.push(file.path);
          revertFiles.push(file);
        }
      }
      if (params.action === "revert" && revertFiles.length > 0) {
        const paths: string[] = [];
        for (const file of revertFiles) {
          const before = record.before.get(file.path);
          if (before === null || before === undefined) {
            if (file.kind === "created") {
              removeFileContent(host.store, record.change.workspace_id, file.path);
            }
          } else {
            restoreFileContent(host.store, record.change.workspace_id, file.path, before);
          }
          paths.push(file.path);
        }
        host.bus.publish(`workspace:${record.change.workspace_id}`, {
          type: "files.changed",
          data: { paths, source: "revert", external: false },
        });
      }
      record.change.review_state = aggregate(record.change.files);
      host.bus.publish(`workspace:${record.change.workspace_id}`, {
        type: "review.changed",
        data: record.change,
      });
    }
    return { reverted, conflicts: [], changes: affected.map((record) => record.change) };
  },
  "change.file.list": ({ session_id }, { host }) => {
    ensureWrites(host.store);
    const state = stateOf(host.store);
    const session = host.store.sessions.get(session_id);
    if (session) {
      for (const item of session.items) {
        if (item.body.type === "change") findChange(host, item.body.change_id);
      }
    }
    const latest = new Map<string, { path: string; kind: FileChangeKind; old_path?: string; change_id: string; changed_ms: number }>();
    let workspaceId: string | undefined = session?.session.workspace_id;
    for (const record of state.changes.values()) {
      if (record.change.session_id !== session_id) continue;
      workspaceId ??= record.change.workspace_id;
      for (const file of record.change.files) {
        const known = latest.get(file.path);
        if (
          known &&
          (known.changed_ms > record.change.created_ms ||
            (known.changed_ms === record.change.created_ms && known.change_id >= record.change.change_id))
        ) {
          continue;
        }
        latest.set(file.path, {
          path: file.path,
          kind: file.kind,
          ...(file.old_path !== undefined && { old_path: file.old_path }),
          change_id: record.change.change_id,
          changed_ms: record.change.created_ms,
        });
      }
    }
    if (workspaceId === undefined) fail("not_found", "Không tìm thấy phiên.");
    const items = [...latest.values()].sort(
      (a, b) => b.changed_ms - a.changed_ms || a.path.localeCompare(b.path, "en"),
    );
    return { items, watermark: host.bus.watermark(`session:${session_id}`) };
  },
  "change.note.add": (params, { host }) => {
    if (!params.body.trim()) invalid("body", "Nội dung ghi chú không được để trống.");
    const known =
      readFileContent(host.store, params.workspace_id, params.path) !== undefined ||
      (params.change_id !== undefined &&
        findChange(host, params.change_id).change.files.some(
          (file) => file.path === params.path || file.old_path === params.path,
        ));
    if (!known) fail("not_found", "Không tìm thấy tệp để ghi chú.", { path: params.path });
    validateAnchor(params.anchor);
    const now = host.store.now();
    const note: ChangeNote = {
      note_id: host.store.id("note"),
      workspace_id: params.workspace_id,
      ...(params.change_id !== undefined && { change_id: params.change_id }),
      path: params.path,
      anchor: params.anchor,
      body: params.body,
      resolved: false,
      outdated: false,
      revision: 1,
      created_ms: now,
      updated_ms: now,
    };
    stateOf(host.store).notes.set(note.note_id, note);
    host.bus.publish(`workspace:${params.workspace_id}`, { type: "note.added", data: note });
    return note;
  },
  "change.note.update": ({ note_id, expected_revision, body, anchor }, { host }) => {
    const note = stateOf(host.store).notes.get(note_id);
    if (!note) fail("not_found", "Không tìm thấy ghi chú.");
    requireNoteRevision(note, expected_revision);
    if (body !== undefined) {
      if (!body.trim()) invalid("body", "Nội dung ghi chú không được để trống.");
      note.body = body;
    }
    if (anchor !== undefined) {
      validateAnchor(anchor);
      note.anchor = anchor;
      note.outdated = false;
    }
    if (body !== undefined || anchor !== undefined) {
      note.revision += 1;
      note.updated_ms = host.store.now();
    }
    host.bus.publish(`workspace:${note.workspace_id}`, { type: "note.updated", data: note });
    return note;
  },
  "change.note.resolve": ({ note_id, expected_revision, resolved }, { host }) => {
    const note = stateOf(host.store).notes.get(note_id);
    if (!note) fail("not_found", "Không tìm thấy ghi chú.");
    requireNoteRevision(note, expected_revision);
    if (note.resolved !== resolved) {
      note.resolved = resolved;
      note.revision += 1;
      note.updated_ms = host.store.now();
    }
    host.bus.publish(`workspace:${note.workspace_id}`, { type: "note.updated", data: note });
    return note;
  },
  "change.note.delete": ({ note_id, expected_revision }, { host }) => {
    const state = stateOf(host.store);
    const note = state.notes.get(note_id);
    if (!note) fail("not_found", "Không tìm thấy ghi chú.");
    requireNoteRevision(note, expected_revision);
    state.notes.delete(note_id);
    host.bus.publish(`workspace:${note.workspace_id}`, {
      type: "note.deleted",
      data: { note_id },
    });
    return {};
  },
  "change.note.list": (params, { host }) => {
    const items = [...stateOf(host.store).notes.values()]
      .filter(
        (note) =>
          note.workspace_id === params.workspace_id &&
          (params.path === undefined || note.path === params.path) &&
          (params.change_id === undefined || note.change_id === params.change_id),
      )
      .sort((a, b) => a.created_ms - b.created_ms || a.note_id.localeCompare(b.note_id));
    return { items, watermark: host.bus.watermark(`workspace:${params.workspace_id}`) };
  },
  "checkpoint.list": ({ workspace_id }, { host }) => {
    if (!workspaceExists(host.store, workspace_id)) {
      fail("not_found", "Không tìm thấy workspace.");
    }
    return { items: checkpointList(host, workspace_id) };
  },
  "checkpoint.diff": ({ workspace_id, checkpoint_id, against }, { host }) => {
    const record = stateOf(host.store).checkpoints.get(checkpoint_id);
    if (!record || record.workspace_id !== workspace_id) {
      fail("not_found", "Không tìm thấy checkpoint.");
    }
    if (against !== undefined && against.kind === "checkpoint") {
      if (against.checkpoint_id === record.partner_id) return { files: record.files };
      const other = stateOf(host.store).checkpoints.get(against.checkpoint_id);
      if (!other || other.workspace_id !== workspace_id) {
        fail("not_found", "Không tìm thấy checkpoint để so sánh.");
      }
      // Two checkpoints without a stored pair: report the files only one of them touched.
      const left = new Map(record.files.map((file) => [file.path, file]));
      const right = new Map(other.files.map((file) => [file.path, file]));
      const files = [...left.values()].filter((file) => !right.has(file.path));
      const back = [...right.values()].filter((file) => !left.has(file.path));
      return { files: [...files, ...back] };
    }
    return { files: record.files };
  },
  "checkpoint.restore": (params, { host }) => {
    if (params.files !== undefined && params.scope !== "files") {
      invalid("files", "Chỉ dùng files khi scope là files.");
    }
    if (params.scope !== "files" && params.session_id === undefined) {
      invalid("session_id", "Cần session_id khi khôi phục hội thoại.");
    }
    const state = stateOf(host.store);
    const record = state.checkpoints.get(params.checkpoint_id);
    if (!record || record.workspace_id !== params.workspace_id) {
      fail("not_found", "Không tìm thấy checkpoint.");
    }
    for (const run of host.turns.runs.values()) {
      if (run.record.session.workspace_id === params.workspace_id) {
        fail("workspace_busy", "Một lượt đang chạy giữ khóa workspace.", {
          turn_id: run.turn.turn_id,
        });
      }
    }
    const session =
      params.session_id === undefined ? undefined : host.store.sessions.get(params.session_id);
    if (params.session_id !== undefined && !session) fail("not_found", "Không tìm thấy phiên.");
    if (session && session.session.workspace_id !== params.workspace_id) {
      invalid("session_id", "Phiên thuộc workspace khác.");
    }
    const now = host.store.now();
    const rescueId = host.store.id("ckp");
    const rescueFiles: FileChange[] = [];
    const rescueSnapshot: Record<string, string> = {};
    const paths: string[] = [];
    const restoreFiles = params.scope === "files" || params.scope === "both";
    if (restoreFiles) {
      const targets = params.files ?? record.files.map((file) => file.path);
      for (const path of targets) {
        if (!(path in record.snapshot)) continue;
        const current = readFileContent(host.store, params.workspace_id, path);
        if (current !== undefined) rescueSnapshot[path] = current;
        const before = record.snapshot[path] as string;
        restoreFileContent(host.store, params.workspace_id, path, before);
        rescueFiles.push({ path, kind: "modified", added_lines: 0, removed_lines: 0 });
        paths.push(path);
      }
      if (paths.length > 0) {
        host.bus.publish(`workspace:${params.workspace_id}`, {
          type: "files.changed",
          data: { paths, source: "revert", external: false },
        });
      }
    }
    const rescue: CheckpointRecord = {
      workspace_id: params.workspace_id,
      checkpoint: {
        checkpoint_id: rescueId,
        session_id: params.session_id ?? record.checkpoint.session_id,
        turn_id: record.checkpoint.turn_id,
        kind: "rescue",
        created_ms: now,
        files_changed: rescueFiles.length,
        ignored_skipped: 0,
      },
      files: rescueFiles,
      snapshot: rescueSnapshot,
      seq: record.seq,
    };
    state.checkpoints.set(rescueId, rescue);
    let cutoff_seq: number | undefined;
    if (params.scope !== "files" && session) {
      cutoff_seq = record.seq;
      const removed = session.items
        .filter((item) => (item.created_ms ?? 0) > record.checkpoint.created_ms)
        .map((item) => item.item_id);
      if (removed.length > 0) {
        const gone = new Set(removed);
        session.items = session.items.filter((item) => !gone.has(item.item_id));
        host.bus.publish(`session:${session.session.session_id}`, {
          type: "item.removed",
          data: { item_ids: removed },
        });
      }
    }
    return {
      rescue_checkpoint_id: rescueId,
      ...(cutoff_seq !== undefined && { cutoff_seq }),
    };
  },
} satisfies Handlers;

function validateAnchor(anchor: NoteAnchor): void {
  if (anchor.kind === "line") {
    if (anchor.range.start_line < 1 || anchor.range.end_line < anchor.range.start_line) {
      invalid("anchor.range", "Khoảng dòng không hợp lệ.");
    }
    return;
  }
  if (!anchor.quote.exact.trim()) {
    invalid("anchor.quote.exact", "Đoạn trích không được để trống.");
  }
}

function requireNoteRevision(note: ChangeNote, expected: number | undefined): void {
  if (expected !== undefined && expected !== note.revision) {
    fail("conflict", "Ghi chú đã được sửa ở nơi khác. Đọc lại rồi thử tiếp.", {
      current_revision: note.revision,
    });
  }
}
