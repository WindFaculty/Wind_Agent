import type {
  ChangeSource,
  FileChangeStatus,
  ModelRef,
  ReviewState,
} from "../../generated/protocol";
import { FIXTURE_FILES } from "./fixtures";

export interface MockHunk {
  hunk_id: string;
  old_start: number;
  old_lines: number;
  new_start: number;
  new_lines: number;
  preview: string;
  conflict: boolean;
  reviewState: ReviewState;
  oldLines: string[];
  newLines: string[];
}

export interface MockChangeSetFile {
  path: string;
  status: FileChangeStatus;
  added: number;
  removed: number;
  preContent: string;
  postContent: string;
  reviewState: ReviewState;
  oldPath?: string;
  preRef?: string;
  postRef?: string;
  binary: boolean;
  hunks: MockHunk[];
}

export interface MockChangeSet {
  changesetId: string;
  workspaceId: string;
  sessionId?: string;
  turnId?: string;
  toolCallId?: string;
  modelRef?: ModelRef;
  source: ChangeSource;
  createdMs: number;
  status: string;
  reviewState: ReviewState;
  files: MockChangeSetFile[];
}

type OpKind = "equal" | "insert" | "delete";

interface Op {
  kind: OpKind;
  text: string;
}

function splitLines(text: string): string[] {
  if (text.length === 0) return [];
  return text.split("\n");
}

function diffOps(oldLines: string[], newLines: string[]): Op[] {
  const rows = oldLines.length + 1;
  const columns = newLines.length + 1;
  const table = new Uint32Array(rows * columns);
  for (let i = oldLines.length - 1; i >= 0; i -= 1) {
    for (let j = newLines.length - 1; j >= 0; j -= 1) {
      const index = i * columns + j;
      if (oldLines[i] === newLines[j]) {
        table[index] = (table[(i + 1) * columns + j + 1] ?? 0) + 1;
      } else {
        const skipOld = table[(i + 1) * columns + j] ?? 0;
        const skipNew = table[i * columns + j + 1] ?? 0;
        table[index] = Math.max(skipOld, skipNew);
      }
    }
  }
  const ops: Op[] = [];
  let i = 0;
  let j = 0;
  while (i < oldLines.length && j < newLines.length) {
    const oldLine = oldLines[i] as string;
    const newLine = newLines[j] as string;
    if (oldLine === newLine) {
      ops.push({ kind: "equal", text: oldLine });
      i += 1;
      j += 1;
    } else if ((table[(i + 1) * columns + j] ?? 0) >= (table[i * columns + j + 1] ?? 0)) {
      ops.push({ kind: "delete", text: oldLine });
      i += 1;
    } else {
      ops.push({ kind: "insert", text: newLine });
      j += 1;
    }
  }
  while (i < oldLines.length) {
    ops.push({ kind: "delete", text: oldLines[i] as string });
    i += 1;
  }
  while (j < newLines.length) {
    ops.push({ kind: "insert", text: newLines[j] as string });
    j += 1;
  }
  return ops;
}

function buildFile(
  changesetId: string,
  fileIndex: number,
  path: string,
  status: FileChangeStatus,
  preContent: string,
  postContent: string,
  conflictIndexes: ReadonlySet<number>,
): MockChangeSetFile {
  const ops = diffOps(splitLines(preContent), splitLines(postContent));
  const hunks: MockHunk[] = [];
  let oldLine = 1;
  let newLine = 1;
  let current: Op[] = [];
  let groupOldStart = 1;
  let groupNewStart = 1;
  let added = 0;
  let removed = 0;

  const flush = (): void => {
    if (current.length === 0) return;
    const oldLines = current.filter((op) => op.kind !== "insert").map((op) => op.text);
    const newLines = current.filter((op) => op.kind !== "delete").map((op) => op.text);
    const hunkIndex = hunks.length;
    hunks.push({
      hunk_id: `hunk-${changesetId}-${fileIndex}-${hunkIndex}`,
      old_start: groupOldStart,
      old_lines: oldLines.length,
      new_start: groupNewStart,
      new_lines: newLines.length,
      preview: current
        .map((op) => `${op.kind === "delete" ? "-" : "+"}${op.text}`)
        .join("\n"),
      conflict: conflictIndexes.has(hunkIndex),
      reviewState: "unreviewed",
      oldLines,
      newLines,
    });
    current = [];
  };

  for (const op of ops) {
    if (op.kind === "equal") {
      flush();
      oldLine += 1;
      newLine += 1;
      continue;
    }
    if (current.length === 0) {
      groupOldStart = oldLine;
      groupNewStart = newLine;
    }
    current.push(op);
    if (op.kind === "delete") {
      oldLine += 1;
      removed += 1;
    } else {
      newLine += 1;
      added += 1;
    }
  }
  flush();

  return {
    path,
    status,
    added,
    removed,
    preContent,
    postContent,
    reviewState: "unreviewed",
    ...(status === "added"
      ? {}
      : { preRef: `cas-${changesetId}-${fileIndex}-pre` }),
    ...(status === "deleted"
      ? {}
      : { postRef: `cas-${changesetId}-${fileIndex}-post` }),
    binary: false,
    hunks,
  };
}

function fixtureContent(path: string): string {
  return FIXTURE_FILES.find((file) => file.path === path)?.content ?? "";
}

export function buildDemoChangesets(workspaceId: string): MockChangeSet[] {
  const baseMain = fixtureContent("src/main.ts");
  const baseApp = fixtureContent("src/app.ts");
  const baseQueue = fixtureContent("src/queue.ts");
  const baseArchitecture = fixtureContent("docs/architecture.md");

  const mainPost = baseMain.replace(
    'const server = createServer({ port: 4310, queue });',
    'const startedAt = Date.now();\nconst server = createServer({ port: 4311, queue });',
  );
  const appPost = `${baseApp}\nexport const health = () => ({ ok: true, startedAt: Date.now() });\n`;
  const queuePost = baseQueue
    .replace(
      "  push(item: T): void {\n    this.items.push(item);\n  }",
      "  push(item: T): void {\n    this.items.push(item);\n  }\n\n  peek(): T | undefined {\n    return this.items[0];\n  }",
    )
    .replace(
      "  drain(): T[] {\n    return this.items.splice(0, this.items.length);\n  }",
      "  drain(limit = this.items.length): T[] {\n    return this.items.splice(0, limit);\n  }",
    );
  const architecturePost = `${baseArchitecture}\n## Duyệt\n\nMọi thay đổi của agent đều có thể giữ hoặc hoàn tác theo hunk.\n`;
  const reviewNotes = `# Ghi chú duyệt\n\nChangeSet thứ hai có một hunk xung đột để thử giao diện.\n`;

  const now = Date.now();

  return [
    {
      changesetId: "cs-demo-1",
      workspaceId,
      sessionId: "sess-demo-1",
      turnId: "turn-demo-1",
      source: "agent",
      createdMs: now - 3_600_000,
      status: "applied",
      reviewState: "unreviewed",
      files: [
        buildFile("cs-demo-1", 0, "src/main.ts", "modified", baseMain, mainPost, new Set()),
        buildFile("cs-demo-1", 1, "src/app.ts", "modified", baseApp, appPost, new Set()),
      ],
    },
    {
      changesetId: "cs-demo-2",
      workspaceId,
      sessionId: "sess-demo-1",
      turnId: "turn-demo-2",
      source: "agent",
      createdMs: now - 1_800_000,
      status: "applied",
      reviewState: "unreviewed",
      files: [
        buildFile("cs-demo-2", 0, "src/queue.ts", "modified", baseQueue, queuePost, new Set([0])),
        buildFile(
          "cs-demo-2",
          1,
          "docs/architecture.md",
          "modified",
          baseArchitecture,
          architecturePost,
          new Set(),
        ),
        buildFile("cs-demo-2", 2, "docs/review-notes.md", "added", "", reviewNotes, new Set()),
      ],
    },
  ];
}

export function aggregateReviewState(states: ReviewState[]): ReviewState {
  if (states.length === 0) return "unreviewed";
  if (states.some((state) => state === "conflict")) return "conflict";
  if (states.every((state) => state === "kept")) return "kept";
  if (states.every((state) => state === "reverted")) return "reverted";
  if (states.every((state) => state === "unreviewed")) return "unreviewed";
  return "partial";
}

export function recomputeReviewState(changeset: MockChangeSet): void {
  for (const file of changeset.files) {
    file.reviewState = aggregateReviewState(file.hunks.map((hunk) => hunk.reviewState));
  }
  changeset.reviewState = aggregateReviewState(
    changeset.files.map((file) => file.reviewState),
  );
}

export function summaryOf(changeset: MockChangeSet) {
  return {
    changeset_id: changeset.changesetId,
    workspace_id: changeset.workspaceId,
    ...(changeset.sessionId === undefined ? {} : { session_id: changeset.sessionId }),
    ...(changeset.turnId === undefined ? {} : { turn_id: changeset.turnId }),
    ...(changeset.toolCallId === undefined ? {} : { tool_call_id: changeset.toolCallId }),
    source: changeset.source,
    status: changeset.status,
    review_state: changeset.reviewState,
    files: changeset.files.length,
    added: changeset.files.reduce((total, file) => total + file.added, 0),
    removed: changeset.files.reduce((total, file) => total + file.removed, 0),
    created_ms: changeset.createdMs,
  };
}
