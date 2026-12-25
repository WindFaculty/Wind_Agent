import { ArrowUp } from "lucide-react";
import { useState, type FormEvent } from "react";
import { useClient } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import css from "./Assistant.module.css";

export function Ask() {
  const client = useClient();
  const [text, setText] = useState("");
  const { busy, problem, act } = useAction();
  const send = async (event: FormEvent) => {
    event.preventDefault();
    const typed = text.trim();
    if (typed && !busy && (await act(() => client.assistant.text.send({ text: typed })))) setText("");
  };
  return (
    <form className={css.ask} onSubmit={(event) => void send(event)}>
      {problem && <p role="alert">{problem}</p>}
      <input
        aria-label="Tin nhắn cho trợ lý ảo"
        placeholder="Nhờ trợ lý một việc"
        value={text}
        onChange={(event) => setText(event.target.value)}
      />
      <Button type="submit" tone="primary" aria-label="Gửi" title="Gửi" disabled={busy || text.trim() === ""}>
        <ArrowUp />
      </Button>
    </form>
  );
}
