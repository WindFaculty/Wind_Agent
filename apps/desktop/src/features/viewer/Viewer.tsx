import { X } from "lucide-react";
import { useEffect, useState } from "react";
import { useDocs, type Area, type Doc } from "@/entities/document";
import { useDrafts } from "@/entities/file";
import { ApiError, useClient } from "@/shared/api";
import { cx } from "@/shared/lib/cx";
import { Empty, Pane } from "@/shared/ui/Pane";
import { Markdown } from "@/shared/ui/markdown/Markdown";
import { FileView } from "./FileView";
import css from "./Viewer.module.css";

const FIRST_BYTES = 256 * 1024;

function BlobText({ blobId }: { blobId: string }) {
  const client = useClient();
  const [state, setState] = useState<{ text?: string; more?: boolean; error?: string }>({});
  useEffect(() => {
    const abort = new AbortController();
    client.blob.read({ blob_id: blobId, max_bytes: FIRST_BYTES }, { signal: abort.signal }).then(
      (blob) =>
        setState(
          blob.encoding === "utf8"
            ? { text: blob.data, more: blob.next_offset !== undefined }
            : { error: "Nội dung này không phải là chữ nên chưa xem được ở đây." },
        ),
      (error: unknown) => {
        if (!abort.signal.aborted) setState({ error: error instanceof ApiError ? error.message : String(error) });
      },
    );
    return () => abort.abort();
  }, [client, blobId]);
  if (state.error) return <Empty>{state.error}</Empty>;
  if (state.text === undefined) return <Empty>Đang mở…</Empty>;
  return (
    <>
      <pre className={css.blob}>{state.text}</pre>
      {state.more && <p className={css.cut}>Chỉ hiện phần đầu của nội dung.</p>}
    </>
  );
}

const NOTHING: Record<Area, string> = {
  agent: "Chưa mở gì. Bấm vào kế hoạch hoặc một kết quả để xem ở đây.",
  left: "Chọn một file ở cây thư mục để xem.",
  right: "Chọn một file ở cây thư mục để xem cạnh file bên trái.",
};

/** Tabs of one area with the document on screen. */
export function Viewer({ area, onSplit }: { area: Area; onSplit?: (doc: Doc) => void }) {
  const { docs, current } = useDocs((state) => state.areas[area]);
  const { select, close } = useDocs.getState();
  const drafts = useDrafts((state) => state.drafts);
  const doc = docs.find((entry) => entry.id === current);
  return (
    <Pane aria-label="Khung xem">
      {docs.length > 0 && (
        <div className={css.tabs}>
          {docs.map((entry) => (
            <div key={entry.id} className={cx(css.tab, entry.id === current && css.on)}>
              <button type="button" aria-current={entry.id === current || undefined} onClick={() => select(area, entry.id)}>
                {entry.title}
                {drafts[entry.id] && <i role="img" aria-label="Chưa lưu" className={css.unsaved} />}
              </button>
              <button type="button" aria-label={`Đóng ${entry.title}`} onClick={() => close(area, entry.id)}>
                <X size={14} />
              </button>
            </div>
          ))}
        </div>
      )}
      {doc?.kind === "file" ? (
        <FileView key={doc.id} doc={doc} area={area} onSplit={onSplit && (() => onSplit(doc))} />
      ) : (
        <div className={css.body}>
          {doc?.kind === "markdown" ? (
            <Markdown page text={doc.text} />
          ) : doc ? (
            <BlobText key={doc.blobId} blobId={doc.blobId} />
          ) : (
            <Empty>{NOTHING[area]}</Empty>
          )}
        </div>
      )}
    </Pane>
  );
}
