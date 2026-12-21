import { useRef, useState } from "react";
import { vi } from "../../i18n/vi";
import type { QuestionSubmit } from "./attentionActions";
import { questionText, type QuestionAttentionItem } from "./attentionModel";

export function QuestionItem({
  item,
  onSubmit,
}: {
  item: QuestionAttentionItem;
  onSubmit: QuestionSubmit;
}) {
  const strings = vi.attention;
  const [answer, setAnswer] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [status, setStatus] = useState<string>();
  const requestRef = useRef<string | undefined>(undefined);

  async function submit(body: string) {
    const trimmed = body.trim();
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
      setStatus(strings.question.sent);
    }
    setBusy(false);
  }

  const inputId = `question-answer-${item.message.id}`;
  const agent = item.workerAgent ?? "worker";
  return (
    <article
      className="attention-item"
      data-attention-kind="question"
      data-attention-key={item.key}
      aria-label={strings.questionLabel(agent, item.runObjective)}
    >
      <header className="attention-item-head">
        <span className="orch-badge orch-badge-accent">{strings.groups.question}</span>
        <span className="muted">{item.runObjective}</span>
        {item.taskTitle ? <span className="muted">· {item.taskTitle}</span> : null}
        <span className="muted">· {strings.worker(agent)}</span>
      </header>
      <p className="attention-body">{questionText(item.message.body)}</p>
      {item.options.length > 0 ? (
        <div className="attention-options" role="group" aria-label={strings.question.suggested}>
          <span className="muted attention-hint">{strings.question.suggested}</span>
          {item.options.map((option) => (
            <button
              key={option}
              type="button"
              className="small"
              disabled={busy}
              onClick={() => void submit(option)}
            >
              {option}
            </button>
          ))}
        </div>
      ) : null}
      <form
        className="attention-form"
        onSubmit={(event) => {
          event.preventDefault();
          void submit(answer);
        }}
      >
        <label className="visually-hidden" htmlFor={inputId}>
          {strings.question.answerLabel}
        </label>
        <input
          id={inputId}
          value={answer}
          disabled={busy}
          aria-label={strings.question.answerLabel}
          onChange={(event) => setAnswer(event.target.value)}
        />
        <button type="submit" className="small primary" disabled={busy || !answer.trim()}>
          {busy ? strings.sending : strings.question.submit}
        </button>
      </form>
      {error ? (
        <p role="alert" className="error-text">
          {error}
        </p>
      ) : null}
      {status ? <p role="status">{status}</p> : null}
    </article>
  );
}
