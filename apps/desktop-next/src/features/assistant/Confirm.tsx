import { useClient, type AssistantConfirm } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import css from "./Assistant.module.css";

/** The assistant waits here: nothing runs until the user agrees. */
export function Confirm({ confirm: { confirm_id, command, reason } }: { confirm: AssistantConfirm }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const answer = (approved: boolean) => void act(() => client.assistant.confirm({ confirm_id, approved }));
  return (
    <section className={css.confirm} aria-label="Trợ lý chờ bạn đồng ý">
      <h3>Trợ lý muốn làm việc này</h3>
      <p>{reason}</p>
      <code>{command}</code>
      {problem && <p role="alert">{problem}</p>}
      <div>
        <Button tone="primary" disabled={busy} onClick={() => answer(true)}>
          Đồng ý
        </Button>
        <Button disabled={busy} onClick={() => answer(false)}>
          Không làm
        </Button>
      </div>
    </section>
  );
}
