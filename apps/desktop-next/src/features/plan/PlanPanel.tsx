import { Check, PanelRightClose } from "lucide-react";
import { useMemo } from "react";
import { useWaitingApprovals } from "@/entities/approval";
import { fileDoc, useDocs } from "@/entities/document";
import { FileList } from "@/entities/file";
import { activeTurn, useSession } from "@/entities/session";
import { useNavigation } from "@/shared/navigation";
import { Button, IconButton } from "@/shared/ui/Button";
import { Pane, PaneHead, PaneSection } from "@/shared/ui/Pane";
import { Meter } from "@/shared/ui/State";
import { ApprovalCard } from "./ApprovalCard";
import { latestPlan, results, steps } from "./plan";
import css from "./PlanPanel.module.css";
import { SessionConfig } from "./SessionConfig";

const WORDS = { done: "Xong", now: "Đang làm", later: "Chưa làm" } as const;

export function PlanPanel({ onCollapse }: { onCollapse?: () => void }) {
  const sessionId = useNavigation((navigation) => navigation.sessionId);
  const state = useSession(sessionId);
  const openDoc = useDocs((docs) => docs.open);
  const waiting = useWaitingApprovals();
  const view = state.status === "ready" ? state.data : undefined;
  const items = view?.items;
  const files = useMemo(() => results(items ?? []), [items]);
  const plan = useMemo(() => latestPlan(items ?? []), [items]);
  const list = view ? steps(view.todos, activeTurn(view) !== undefined) : [];
  const done = list.filter((step) => step.state === "done").length;
  // Requests without a conversation come from background runs: they are for the user too.
  const asked = waiting.filter(({ source }) => source.session_id === undefined || source.session_id === sessionId);

  return (
    <Pane side aria-label="Kế hoạch">
      <PaneHead title="Kế hoạch">
        {plan && (
          <Button
            onClick={() =>
              openDoc("agent", {
                id: plan.item_id,
                title: plan.body.title ?? "Kế hoạch",
                kind: "markdown",
                text: plan.body.text,
              })
            }
          >
            Mở file
          </Button>
        )}
        {onCollapse && (
          <IconButton label="Thu gọn khung kế hoạch" onClick={onCollapse}>
            <PanelRightClose />
          </IconButton>
        )}
      </PaneHead>
      <div className={css.body}>
        {asked.map((approval) => (
          <ApprovalCard key={approval.approval_id} approval={approval} />
        ))}
        <PaneSection>
          <h3 className={css.row}>
            Các bước
            {list.length > 0 && <span>{Math.round((done / list.length) * 100)}%</span>}
          </h3>
          {list.length > 0 ? (
            <>
              <Meter value={done / list.length} label="Tiến độ kế hoạch" />
              <ol className={css.steps}>
                {list.map((step, index) => (
                  <li key={index} className={css[step.state]}>
                    <span className={css.dot} role="img" aria-label={WORDS[step.state]}>
                      {step.state === "done" && <Check size={12} strokeWidth={3} />}
                    </span>
                    {step.text}
                  </li>
                ))}
              </ol>
            </>
          ) : (
            <p className={css.muted}>Agent chính chưa chia bước cho hội thoại này.</p>
          )}
        </PaneSection>
        <PaneSection>
          <h3>Kết quả</h3>
          {files.length === 0 && <p className={css.muted}>Chưa có tệp nào được viết hoặc sửa.</p>}
          <FileList
            files={files}
            onOpen={(path) => view && openDoc("agent", fileDoc(view.session.workspace_id, path))}
          />
        </PaneSection>
        {view && <SessionConfig session={view.session} />}
      </div>
    </Pane>
  );
}
