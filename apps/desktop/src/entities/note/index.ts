import { defineLive, useLive, type ChangeNote, type WorkspaceEvent } from "@/shared/api";

export function applyNoteEvent(notes: ChangeNote[], event: WorkspaceEvent): ChangeNote[] {
  if (event.type === "note.deleted") return notes.filter((note) => note.note_id !== event.data.note_id);
  if (event.type !== "note.added" && event.type !== "note.updated") return notes;
  const at = notes.findIndex((note) => note.note_id === event.data.note_id);
  return at < 0 ? [...notes, event.data] : notes.with(at, event.data);
}

export const notesLive = defineLive<string, ChangeNote[], `workspace:${string}`>({
  key: (workspaceId) => workspaceId,
  topic: (workspaceId) => `workspace:${workspaceId}`,
  load: async (client, workspace_id) => {
    const { items, watermark } = await client.change.note.list({ workspace_id });
    return { data: items, watermark };
  },
  apply: applyNoteEvent,
  // An edit can move a note or leave it without its place; only the host knows.
  reloads: (event) => event.type === "files.changed",
});

const NONE: never[] = [];

/** Notes of a project that still need something done. */
export function useOpenNotes(workspaceId: string): ChangeNote[] {
  const state = useLive(notesLive, workspaceId);
  return state.status === "ready" ? state.data.filter((note) => !note.resolved) : NONE;
}
