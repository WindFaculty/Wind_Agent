import { useState } from "react";
import { useSetting } from "@/entities/setting";
import { useClient, type MemoryUpkeepReport } from "@/shared/api";
import { formatWhen } from "@/shared/lib/format";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Line } from "./Line";
import css from "./Settings.module.css";

interface Props {
  workspaceId: string;
  /** Called when notes may have changed. */
  onChanged(): void;
}

function Report({ report, workspaceId, onChanged }: Props & { report: MemoryUpkeepReport }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [conflicts, setConflicts] = useState(0);
  const { batch_id, scope, diff, undone } = report;
  const undo = (id: string) =>
    act(async () => {
      const place = scope === "workspace" ? { workspace_id: workspaceId } : {};
      const result = await client.memory.undo({ batch_id: id, scope, ...place });
      setConflicts(result.conflicts.length);
      onChanged();
    });
  return (
    <li>
      <div>
        <b>{formatWhen(report.created_ms)}</b> <small>{scope === "user" ? "mọi dự án" : "dự án này"}</small>
        <p title={report.summary}>{report.summary}</p>
        {diff.length > 0 && (
          <details>
            <summary>{diff.length} ghi nhớ đã đổi</summary>
            {diff.map((item) => (
              <p key={item.memory_id} className={css.note}>
                <del>{item.before}</del> {item.after ?? "đã bỏ"}
              </p>
            ))}
          </details>
        )}
        {conflicts > 0 && <p>{conflicts} ghi nhớ đã được sửa sau đó nên giữ nguyên.</p>}
        {problem && <p role="alert">{problem}</p>}
        {undone ? (
          <p>Đã hoàn tác.</p>
        ) : (
          batch_id !== undefined && (
            <div className={css.links}>
              <button type="button" data-link disabled={busy} onClick={() => void undo(batch_id)}>
                Hoàn tác lần dọn này
              </button>
            </div>
          )
        )}
      </div>
    </li>
  );
}

/** Merges and drops old notes, on a timer or now. */
export function Upkeep({ reports, workspaceId, onChanged }: Props & { reports: MemoryUpkeepReport[] }) {
  const client = useClient();
  const { setting, save } = useSetting();
  const { busy, problem, act } = useAction();
  const run = () =>
    act(async () => {
      const jobs = await Promise.all([
        client.memory.upkeep.run({ scope: "user" }),
        client.memory.upkeep.run({ scope: "workspace", workspace_id: workspaceId }),
      ]);
      await Promise.all(jobs.map((job) => job.wait()));
      onChanged();
    });
  return (
    <section>
      <h3>Dọn bộ nhớ</h3>
      <p>Gộp các ghi nhớ trùng và bỏ ghi nhớ đã cũ. Mỗi lần dọn đều hoàn tác được.</p>
      {setting && (
        <Line
          label="Tự dọn theo lịch"
          on={setting.memory.upkeep.enabled}
          onChange={(enabled) =>
            void save((old) => ({ memory: { ...old.memory, upkeep: { ...old.memory.upkeep, enabled } } }))
          }
        />
      )}
      {problem && <p role="alert">{problem}</p>}
      {/* The host tidies only while both are on. */}
      {setting?.memory.enabled && setting.memory.upkeep.enabled && (
        <div className={css.actions}>
          <Button disabled={busy} onClick={() => void run()}>
            {busy ? "Đang dọn" : "Dọn ngay"}
          </Button>
        </div>
      )}
      <ul className={css.list}>
        {reports.map((report) => (
          <Report key={report.upkeep_id} report={report} workspaceId={workspaceId} onChanged={onChanged} />
        ))}
      </ul>
    </section>
  );
}
