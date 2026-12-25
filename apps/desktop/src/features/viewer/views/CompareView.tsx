import { useEffect, useState } from "react";
import { readBlob, useClient, type ChangeSummary } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { formatTime, formatWhen } from "@/shared/lib/format";
import { cx } from "@/shared/lib/cx";
import { SelectField } from "@/shared/ui/Field";
import { Empty } from "@/shared/ui/Pane";
import { parseDiff, type DiffRow } from "../diff";
import css from "./CompareView.module.css";

interface Shown {
  rows?: DiffRow[];
  binary?: boolean;
  error?: string;
}

const SIGNS: Record<DiffRow["kind"], string> = { same: " ", added: "+", removed: "−", gap: "" };

/** What one earlier change did to a file. For looking back only: nothing here has to be approved. */
export function CompareView({ path, changes }: { path: string; changes: readonly ChangeSummary[] }) {
  const client = useClient();
  const now = useNow();
  const [picked, setPicked] = useState<string>();
  const [shown, setShown] = useState<Shown>({});
  const change = changes.find((entry) => entry.change_id === picked) ?? changes[0];
  const changeId = change?.change_id;

  useEffect(() => {
    if (changeId === undefined) return;
    const abort = new AbortController();
    const load = async (): Promise<Shown> => {
      const { binary, diff } = await client.change.diff.get({ change_id: changeId, path }, { signal: abort.signal });
      if (binary) return { binary };
      return { rows: parseDiff(await (await readBlob(client, diff, abort.signal)).text()) };
    };
    setShown({});
    load().then(
      (next) => !abort.signal.aborted && setShown(next),
      (error: unknown) =>
        !abort.signal.aborted && setShown({ error: error instanceof Error ? error.message : String(error) }),
    );
    return () => abort.abort();
  }, [client, changeId, path]);

  if (!change) return <Empty>File này chưa có thay đổi nào được ghi lại.</Empty>;
  const own = change.files.find((file) => file.path === path);
  const when = (ms: number) => {
    const day = formatWhen(ms, now);
    return day.includes("/") ? `${day} ${formatTime(ms)}` : day;
  };
  const by = ({ source }: ChangeSummary) =>
    source === "user" ? "Bạn sửa" : source === "revert" ? "Hoàn tác" : "Agent sửa";

  return (
    <div className={css.compare}>
      <header>
        <SelectField
          label="Lần sửa"
          value={change.change_id}
          options={changes.map((entry) => [entry.change_id, `${by(entry)} lúc ${when(entry.created_ms)}`])}
          onChange={setPicked}
        />
        {own && (
          <p>
            Thêm {own.added_lines} dòng, bỏ {own.removed_lines} dòng
          </p>
        )}
      </header>
      {shown.error ? (
        <Empty>
          <p role="alert">{shown.error}</p>
        </Empty>
      ) : shown.binary ? (
        <Empty>File này không phải là chữ nên không so sánh được.</Empty>
      ) : !shown.rows ? (
        <Empty>Đang mở phần so sánh.</Empty>
      ) : (
        <div className={css.scroll}>
          <div className={css.code}>
            {shown.rows.map(({ kind, text, line }, index) => (
              <div key={index} className={cx(css[kind])}>
                {kind !== "gap" && (
                  <>
                    <span>{line}</span>
                    <span>{SIGNS[kind]}</span>
                    {text || "\u200b"}
                  </>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
