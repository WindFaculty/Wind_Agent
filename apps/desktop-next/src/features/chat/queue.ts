import type { ContentBlock, Item } from "@/shared/api";

/** A message sent while the agent works. The host adds it to the history once the agent reads it. */
export interface Queued {
  id: string;
  turnId: string;
  content: ContentBlock[];
  /** The newest item when it was sent. */
  after: string | undefined;
}

// Pictures come back stored by the host, so only the text can be compared.
const textOf = (content: readonly ContentBlock[]): string =>
  content.flatMap((block) => (block.type === "text" ? [block.text] : [])).join("\n");

/** The messages the agent has not read yet. */
export function unread(queue: readonly Queued[], items: readonly Item[]): Queued[] {
  const taken = new Set<string>();
  return queue.filter(({ after, content }) => {
    const from = items.findIndex((item) => item.item_id === after) + 1;
    const read = items
      .slice(from)
      .find(
        ({ item_id, body }) =>
          body.type === "user_message" && !taken.has(item_id) && textOf(body.content) === textOf(content),
      );
    if (read) taken.add(read.item_id);
    return !read;
  });
}
