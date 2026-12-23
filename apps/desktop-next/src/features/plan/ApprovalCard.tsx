import { useState } from "react";
import { ApiError, useClient, type Approval, type ApprovalDecision } from "@/shared/api";
import { Button } from "@/shared/ui/Button";
import { PaneSection } from "@/shared/ui/Pane";
import css from "./PlanPanel.module.css";

export function ApprovalCard({ approval }: { approval: Approval }) {
  const client = useClient();
  const [sent, setSent] = useState(false);
  const [problem, setProblem] = useState<string>();

  async function decide(decision: ApprovalDecision, remember = false) {
    setSent(true);
    setProblem(undefined);
    try {
      // The card goes away when the host reports the approval as resolved.
      await client.approval.decide({ approval_id: approval.approval_id, decision, ...(remember && { remember }) });
    } catch (error) {
      setProblem(error instanceof ApiError ? error.message : String(error));
      setSent(false);
    }
  }

  return (
    <PaneSection className={css.ask} aria-label="Yêu cầu quyền">
      <h3>Cần bạn cho phép</h3>
      {approval.source.label !== undefined && <p className={css.muted}>{approval.source.label}</p>}
      <p>{approval.summary}</p>
      {approval.command !== undefined && <code>{approval.command}</code>}
      {approval.command === undefined && approval.paths.length > 0 && <code>{approval.paths.join("\n")}</code>}
      {problem && <p role="alert">{problem}</p>}
      <Button tone="primary" disabled={sent} onClick={() => void decide("allow")}>
        Cho phép lần này
      </Button>
      <div className={css.pair}>
        {approval.can_remember && (
          <Button disabled={sent} onClick={() => void decide("allow", true)}>
            Luôn cho phép
          </Button>
        )}
        <Button tone="danger" disabled={sent} onClick={() => void decide("deny")}>
          Từ chối
        </Button>
      </div>
    </PaneSection>
  );
}
