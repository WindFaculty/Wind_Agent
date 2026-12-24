import type { Client } from "@windagent/api-client";
import { useEffect, useState } from "react";
import { useClient } from "./context";

const bytesOf = (base64: string): Uint8Array<ArrayBuffer> => Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));

export async function readBlob(client: Client, blob_id: string, signal?: AbortSignal): Promise<Blob> {
  const parts: BlobPart[] = [];
  let type = "";
  let offset: number | undefined = 0;
  while (offset !== undefined) {
    const part = await client.blob.read({ blob_id, offset }, signal && { signal });
    parts.push(part.encoding === "utf8" ? part.data : bytesOf(part.data));
    type = part.media_type ?? type;
    offset = part.next_offset;
  }
  return new Blob(parts, { type });
}

/** Address for an `<img>`. The previous picture stays until the next one is ready. */
export function useImage(blobId: string | undefined): string | undefined {
  const client = useClient();
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    if (blobId === undefined) return;
    const abort = new AbortController();
    readBlob(client, blobId, abort.signal).then(
      (blob) => {
        if (!abort.signal.aborted && blob.type.startsWith("image/")) setUrl(URL.createObjectURL(blob));
      },
      () => {},
    );
    return () => abort.abort();
  }, [client, blobId]);
  useEffect(() => () => void (url && URL.revokeObjectURL(url)), [url]);
  return blobId === undefined ? undefined : url;
}

/** The same for a picture that came inside a message. The desktop app does not allow `data:` addresses. */
export function useInlineImage(base64: string | undefined, type: string): string | undefined {
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    if (base64 === undefined) return;
    const made = URL.createObjectURL(new Blob([bytesOf(base64)], { type }));
    setUrl(made);
    return () => URL.revokeObjectURL(made);
  }, [base64, type]);
  return base64 === undefined ? undefined : url;
}
