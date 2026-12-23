import type { Cursor } from "../generated/types";
import { invalid } from "./fail";

/** Sort key of a list that is shown newest first. */
export type Key = [time: number, id: string];

const after = ([time, id]: Key, [otherTime, otherId]: Key): number =>
  otherTime - time || (id < otherId ? 1 : id > otherId ? -1 : 0);

export function pageSize(limit: number | undefined, fallback = 50): number {
  if (limit === undefined) return fallback;
  if (!Number.isInteger(limit) || limit < 1) invalid("limit", "limit phải là số nguyên dương.");
  return Math.min(limit, 200);
}

/** Keyset paging: entries added in front of the cursor do not shift later pages. */
export function newestFirst<T>(
  entries: Iterable<T>,
  keyOf: (entry: T) => Key,
  params: { cursor?: Cursor; limit?: number },
): { items: T[]; next_cursor?: Cursor } {
  const limit = pageSize(params.limit);
  let rest = [...entries].sort((a, b) => after(keyOf(a), keyOf(b)));
  if (params.cursor !== undefined) {
    const [time, id] = params.cursor.split("|");
    if (id === undefined) invalid("cursor", "Cursor không hợp lệ.");
    const last: Key = [Number(time), id];
    rest = rest.filter((entry) => after(keyOf(entry), last) > 0);
  }
  const items = rest.slice(0, limit);
  const tail = items.at(-1);
  if (rest.length <= limit || tail === undefined) return { items };
  return { items, next_cursor: keyOf(tail).join("|") };
}
