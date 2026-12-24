import { useState } from "react";

/** A link that asks once before it removes something. */
export function Removal({ question, busy, onRemove }: { question: string; busy: boolean; onRemove(): void }) {
  const [asking, setAsking] = useState(false);
  if (!asking)
    return (
      <button type="button" data-link onClick={() => setAsking(true)}>
        Xóa
      </button>
    );
  return (
    <>
      <span>{question}</span>
      <button type="button" data-link disabled={busy} onClick={onRemove}>
        Xóa hẳn
      </button>
      <button type="button" data-link onClick={() => setAsking(false)}>
        Giữ lại
      </button>
    </>
  );
}
