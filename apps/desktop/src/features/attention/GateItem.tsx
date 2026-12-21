import { useRef, useState } from "react";
import { vi } from "../../i18n/vi";
import type { GateSubmit } from "./attentionActions";
import type { GateAttentionItem } from "./attentionModel";

export function GateItem({
  item,
  onSubmit,
}: {
  item: GateAttentionItem;
  onSubmit: GateSubmit;
}) {
  const strings = vi.attention;
  const [answer, setAnswer] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [status, setStatus] = useState<string>();
  const requestRef = useRef<string | undefined>(undefined);

  async function submit(resolution: string) {
    const trimmed = resolution.trim();
    if (busy || !trimmed) return;
    setBusy(true);
    setError(undefined);
    setStatus(undefined);
    const requestId = requestRef.current ?? (requestRef.current = crypto.randomUUID());
    const outcome = await onSubmit(item, trimmed, requestId);
    if (outcome.error) {
      setError(outcome.error);
      if (!outcome.network) requestRef.current = undefined;
    } else {
      requestRef.current = undefined;
      setAnswer("");
      setStatus(strings.gate.sent);
    }
    setBusy(false);
  }

  const inputId = `gate-answer-${item.gate.id}`;
  return (
    <article
      className="attention-item"
      data-attention-kind="gate"
      data-attention-key={item.key}
      aria-label={strings.gateLabel(item.gate.question)}
    >
      <header className="attention-item-head">
        <span className="orch-badge orch-badge-warn">{strings.groups.gate}</span>
        <span className="muted">{item.runObjective}</span>
        {item.taskTitle ? <span className="muted">· {item.taskTitle}</span> : null}
      </header>
      <p className="attention-question">{item.gate.question}</p>
      <p className="muted attention-hint">{strings.gate.blockedHint}</p>
      {item.gate.options.length > 0 ? (
        <div className="attention-options" role="group" aria-label={strings.gateLabel(item.gate.question)}>
          {item.gate.options.map((option) => (
            <button
              key={option}
              type="button"
              className="small primary"
              disabled={busy}
              aria-label={strings.gate.chooseLabel(option, item.gate.question)}
              onClick={() => void submit(option)}
            >
              {strings.gate.choose(option)}
            </button>
          ))}
        </div>
      ) : (
        <form
          className="attention-form"
          onSubmit={(event) => {
            event.preventDefault();
            void submit(answer);
          }}
        >
          <label className="visually-hidden" htmlFor={inputId}>
            {strings.gate.answerLabel}
          </label>
          <input
            id={inputId}
            value={answer}
            disabled={busy}
            aria-label={strings.gate.answerLabel}
            onChange={(event) => setAnswer(event.target.value)}
          />
          <button type="submit" className="small primary" disabled={busy || !answer.trim()}>
            {busy ? strings.sending : strings.gate.submit}
          </button>
        </form>
      )}
      {error ? (
        <p role="alert" className="error-text">
          {error}
        </p>
      ) : null}
      {status ? <p role="status">{status}</p> : null}
    </article>
  );
}
