import { useState } from "react";
import { modelName } from "@/shared/lib/model";
import { ApiError, useClient, useSupports, type Permission, type Session } from "@/shared/api";
import { SelectField } from "@/shared/ui/Field";
import { PaneSection } from "@/shared/ui/Pane";
import css from "./PlanPanel.module.css";

const PERMISSIONS: readonly (readonly [Permission, string])[] = [
  ["ask_risky", "Chỉ hỏi việc rủi ro"],
  ["auto", "Tự chạy, không hỏi"],
  ["read_only", "Chỉ đọc, không sửa gì"],
];
const WORKERS = [1, 2, 3, 4, 6, 8];

export function SessionConfig({ session }: { session: Session }) {
  const client = useClient();
  const editable = useSupports("session.config.set");
  const [problem, setProblem] = useState<string>();
  const { session_id, permission, max_workers, model_ref } = session;

  function save(change: { permission?: Permission; max_workers?: number }) {
    setProblem(undefined);
    client.session.config
      .set({ session_id, ...change })
      .catch((error: unknown) => setProblem(error instanceof ApiError ? error.message : String(error)));
  }

  return (
    <PaneSection>
      <h3>Cấu hình</h3>
      <dl className={css.field}>
        <dt>Model</dt>
        <dd>{modelName(model_ref)}</dd>
      </dl>
      <SelectField
        label="Quyền"
        disabled={!editable}
        value={permission}
        options={PERMISSIONS}
        onChange={(value) => save({ permission: value as Permission })}
      />
      {max_workers !== undefined && (
        <SelectField
          label="Số worker cùng lúc"
          disabled={!editable}
          value={String(max_workers)}
          options={[...new Set([...WORKERS, max_workers])].sort((a, b) => a - b).map((count) => [`${count}`, `${count}`])}
          onChange={(value) => save({ max_workers: Number(value) })}
        />
      )}
      {problem && <p role="alert">{problem}</p>}
    </PaneSection>
  );
}
