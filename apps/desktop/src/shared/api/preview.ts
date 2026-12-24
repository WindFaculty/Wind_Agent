import type { Client } from "@windagent/api-client";

export interface PreviewRef {
  workspace_id: string;
  path: string;
}
/** An address, or the page itself where nothing serves addresses. */
export type Preview = { src: string } | { srcDoc: string };
type Opener = (client: Client, file: PreviewRef) => Promise<Preview>;

let opener: Opener = async (client, file) => ({ src: (await client.file.preview.open(file)).url });

/** The in-memory host has no server for pages, so its connection brings its own way. */
export function setPreviewOpener(next: Opener): void {
  opener = next;
}
export const openPreview: Opener = (client, file) => opener(client, file);
