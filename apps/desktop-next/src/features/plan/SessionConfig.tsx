import { useState } from "react";
import { chatModels, modelOptions, useCatalog, useModelName } from "@/entities/catalog";
import { ApiError, useClient, useSupports, type ModelRef, type Permission, type Session } from "@/shared/api";
import { AUTO, modelKey, sameModel } from "@/shared/lib/model";
import { SelectField } from "@/shared/ui/Field";
import { PaneSection } from "@/shared/ui/Pane";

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
  const catalog = useCatalog();
  const nameOf = useModelName();
  const models = [AUTO, ...(catalog.status === "ready" ? chatModels(catalog.data) : [])];
  const { session_id, permission, max_workers, model_ref } = session;

  function save(change: { permission?: Permission; max_workers?: number; model_ref?: ModelRef }) {
    setProblem(undefined);
    client.session.config
      .set({ session_id, ...change })
      .catch((error: unknown) => setProblem(error instanceof ApiError ? error.message : String(error)));
  }

  return (
    <PaneSection>
      <h3>Cấu hình</h3>
      <SelectField
        label="Model"
        disabled={!editable}
        value={modelKey(model_ref)}
        options={modelOptions(models, model_ref, nameOf)}
        onChange={(key) => {
          const model = models.find((entry) => modelKey(entry) === key);
          if (model && !sameModel(model, model_ref))
            save({ model_ref: { provider_id: model.provider_id, model_id: model.model_id } });
        }}
      />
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
