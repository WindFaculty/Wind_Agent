import { ArrowUp, Mic, Paperclip, Square, X } from "lucide-react";
import { useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { excerptBlocks, quoteText, useExcerpts } from "@/entities/excerpt";
import type { ContentBlock } from "@/shared/api";
import { baseName } from "@/shared/lib/format";
import { Button, IconButton } from "@/shared/ui/Button";
import css from "./Composer.module.css";
import { readImage, type Attachment } from "./attachment";

interface Props {
  running: boolean;
  /** The voice call with this agent, while there is one. */
  call: ReactNode;
  /** Starts a call; absent when none can start now. */
  onTalk: (() => void) | undefined;
  /** Resolves with `true` when the message was taken, which clears the box. */
  onSend(content: ContentBlock[]): Promise<boolean>;
  onStop(): void;
  onError(message: string): void;
}

export function Composer({ running, call, onTalk, onSend, onStop, onError }: Props) {
  const [text, setText] = useState("");
  const [images, setImages] = useState<Attachment[]>([]);
  const { items: excerpts, remove, clear } = useExcerpts();
  const [sending, setSending] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const ready = !sending && (text.trim() !== "" || images.length > 0 || excerpts.length > 0);

  async function send() {
    if (!ready) return;
    setSending(true);
    const typed = text.trim();
    const content: ContentBlock[] = [
      ...(typed ? [{ type: "text" as const, text: typed }] : []),
      ...excerpts.flatMap(excerptBlocks),
      ...images.map((image) => image.block),
    ];
    if (await onSend(content)) {
      setText("");
      setImages([]);
      clear(excerpts.map((excerpt) => excerpt.id));
    }
    setSending(false);
  }

  function onKeyDown(event: KeyboardEvent) {
    // While the Vietnamese input method composes, Enter only confirms the word.
    if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return;
    event.preventDefault();
    void send();
  }

  async function attach(files: Iterable<File>) {
    for (const file of files) {
      try {
        const image = await readImage(file);
        setImages((list) => [...list, image]);
      } catch (error) {
        onError(error instanceof Error ? error.message : String(error));
      }
    }
  }

  return (
    <div className={css.box}>
      {call}
      {excerpts.length > 0 && (
        <ul className={css.excerpts} aria-label="Đoạn gửi kèm">
          {excerpts.map(({ id, path, quote, note }) => (
            <li key={id} title={path}>
              <span>
                {note && <b>{note}</b>}
                <q>{quoteText(quote)}</q>
                <small>{baseName(path)}</small>
              </span>
              <button type="button" aria-label={`Bỏ đoạn trong ${baseName(path)}`} onClick={() => remove(id)}>
                <X size={14} />
              </button>
            </li>
          ))}
        </ul>
      )}
      {images.length > 0 && (
        <ul className={css.images}>
          {images.map((image) => (
            <li key={image.id}>
              <img src={image.url} alt={image.name} />
              <button
                type="button"
                aria-label={`Bỏ ${image.name}`}
                onClick={() => setImages((list) => list.filter((other) => other !== image))}
              >
                <X size={13} />
              </button>
            </li>
          ))}
        </ul>
      )}
      <textarea
        aria-label="Tin nhắn cho agent chính"
        placeholder={call ? "Hoặc gõ thêm ở đây" : running ? "Nhắn thêm để chỉnh hướng việc đang làm" : "Giao việc cho agent chính"}
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={onKeyDown}
        onPaste={(event) => {
          if (event.clipboardData.files.length === 0) return;
          event.preventDefault();
          void attach(event.clipboardData.files);
        }}
      />
      <div className={css.row}>
        <input
          ref={picker}
          hidden
          type="file"
          accept="image/png,image/jpeg,image/webp,image/gif"
          multiple
          onChange={(event) => {
            void attach([...(event.target.files ?? [])]);
            event.target.value = "";
          }}
        />
        <IconButton label="Đính kèm ảnh" onClick={() => picker.current?.click()}>
          <Paperclip />
        </IconButton>
        <span className={css.gap} />
        {running && (
          <Button tone="danger" onClick={onStop}>
            <Square />
            Dừng
          </Button>
        )}
        {onTalk && (
          <Button onClick={onTalk}>
            <Mic />
            Nói chuyện
          </Button>
        )}
        <Button tone="primary" aria-label="Gửi" title="Gửi" disabled={!ready} onClick={() => void send()}>
          <ArrowUp />
        </Button>
      </div>
    </div>
  );
}
