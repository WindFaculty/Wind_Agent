import {
  defineLive,
  updateLive,
  useLive,
  type ChangeSummary,
  type Client,
  type FileListEntry,
  type FileReadResult,
  type FileVersion,
} from "@/shared/api";

/** Longer files are shown up to here and cannot be edited, or saving would cut them. */
export const MAX_LINES = 5000;
const PAGE = 500;

export interface FileRef {
  workspaceId: string;
  path: string;
}
const keyOf = ({ workspaceId, path }: FileRef) => `${workspaceId}:${path}`;
const topicOf = ({ workspaceId }: FileRef) => `workspace:${workspaceId}` as const;

const byName = (a: FileListEntry, b: FileListEntry) =>
  a.kind === b.kind ? a.path.localeCompare(b.path, "vi", { numeric: true }) : a.kind === "directory" ? -1 : 1;

/** One folder, without what is inside its own folders. */
export const folderLive = defineLive<FileRef, FileListEntry[], `workspace:${string}`>({
  key: keyOf,
  topic: topicOf,
  load: async (client, { workspaceId: workspace_id, path }) => {
    const first = await client.file.list({ workspace_id, path, depth: 1, limit: PAGE });
    const items = [...first.items];
    for (let cursor = first.next_cursor; cursor !== undefined; ) {
      const page = await client.file.list({ workspace_id, path, depth: 1, limit: PAGE, cursor });
      items.push(...page.items);
      cursor = page.next_cursor;
    }
    return { data: items.toSorted(byName), watermark: first.watermark };
  },
  reloads: (event, { path }) =>
    event.type === "files.changed" && event.data.paths.some((changed) => path === "" || changed.startsWith(`${path}/`)),
});

export type FileContent = Omit<FileReadResult, "watermark">;

export const fileLive = defineLive<FileRef, FileContent, `workspace:${string}`>({
  key: keyOf,
  topic: topicOf,
  load: async (client, { workspaceId: workspace_id, path }) => {
    const range = { start_line: 1, end_line: MAX_LINES };
    const { watermark, ...data } = await client.file.read({ workspace_id, path, range });
    return { data, watermark };
  },
  reloads: (event, { path }) => event.type === "files.changed" && event.data.paths.includes(path),
});

/** Saves an edit made on `base`. The host refuses when the file changed since. */
export async function saveFile(client: Client, file: FileRef, content: string, base: FileVersion): Promise<FileVersion> {
  const { version } = await client.file.write({
    workspace_id: file.workspaceId,
    path: file.path,
    content,
    expected_version: base,
  });
  updateLive(client, fileLive, file, (old) => ({ ...old, content, version }));
  return version;
}

const changesLive = defineLive<string, ChangeSummary[], `workspace:${string}`>({
  key: (workspaceId) => workspaceId,
  topic: (workspaceId) => `workspace:${workspaceId}`,
  load: async (client, workspace_id) => {
    const { items, watermark } = await client.change.list({ workspace_id, limit: 100 });
    return { data: items, watermark };
  },
  reloads: (event) => event.type === "files.changed" || event.type === "review.changed",
});

const RECENT_MS = 24 * 60 * 60 * 1000;

/** Files that agents wrote in the last day, with the word shown in the tree. */
export function recentChanges(changes: readonly ChangeSummary[], now: number): Map<string, string> {
  const marks = new Map<string, string>();
  const recent = changes.filter((change) => change.source !== "user" && now - change.created_ms < RECENT_MS);
  // Oldest first: a file that was created and then edited is still new to the user.
  for (const { files } of recent.toSorted((a, b) => a.created_ms - b.created_ms))
    for (const { path, kind } of files) {
      if (kind === "deleted") marks.delete(path);
      else if (kind !== "modified" || !marks.has(path)) marks.set(path, kind === "modified" ? "đã sửa" : "mới");
    }
  return marks;
}

export const useFolder = (file: FileRef) => useLive(folderLive, file);
export const useFile = (file: FileRef) => useLive(fileLive, file);
const NONE: never[] = [];
export function useChanges(workspaceId: string): ChangeSummary[] {
  const state = useLive(changesLive, workspaceId);
  return state.status === "ready" ? state.data : NONE;
}

const MAX_NAMES = 50;

/** Files whose path contains `words`, best match first. */
export async function findByName(client: Client, workspace_id: string, words: string, signal: AbortSignal) {
  const { items } = await client.file.find({ workspace_id, query: words, limit: MAX_NAMES }, { signal });
  return { found: items.map(({ path }) => path), complete: items.length < MAX_NAMES };
}
