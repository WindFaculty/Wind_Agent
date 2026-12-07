import type { HostClient } from "../../ipc/host";

const MAX_CHUNK = 512 * 1024;

/** Reads a CAS object referenced by `changeset/get`, paging `blob/read`. */
export async function readContentRef(host: HostClient, ref: string): Promise<string> {
  let offset = 0;
  let content = "";
  for (;;) {
    const result = await host.call("blob/read", {
      ref,
      offset,
      len: MAX_CHUNK,
    });
    content += result.content;
    offset += new TextEncoder().encode(result.content).length;
    if (offset >= Number(result.total_len) || result.content.length === 0) break;
  }
  return content;
}
