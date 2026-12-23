import { changeAuto, type Catalog } from "@/entities/catalog";
import { useClient, type AutoModel } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { PageHead } from "@/shared/ui/Page";
import { Segmented } from "@/shared/ui/Segmented";
import { Switch } from "@/shared/ui/Switch";
import css from "./AutoModel.module.css";
import { Classifier } from "./Classifier";
import { Rules } from "./Rules";
import { Tiers } from "./Tiers";

export type Change = (edit: (auto: AutoModel) => AutoModel) => void;

export function AutoModelPanel({ catalog }: { catalog: Catalog }) {
  const client = useClient();
  const { problem, act } = useAction();
  const { auto } = catalog;
  const change: Change = (edit) => void act(() => changeAuto(client, edit));
  const byTier = auto.mode === "tiers" || auto.otherwise.kind === "tiers";
  return (
    <>
      <PageHead title="Auto model" lead="Khi agent hoặc worker để model là Tự chọn, gateway chọn theo cách dưới đây.">
        <div className={css.row}>
          <span>{auto.enabled ? "Bật" : "Tắt"}</span>
          <Switch
            label={auto.enabled ? "Tắt Auto model" : "Bật Auto model"}
            on={auto.enabled}
            onChange={(enabled) => change((old) => ({ ...old, enabled }))}
          />
        </div>
      </PageHead>
      <div className={css.row}>
        <Segmented
          label="Cách chọn model"
          value={auto.mode}
          options={[
            ["tiers", "Theo sức mạnh"],
            ["rules", "Theo rule"],
          ]}
          onChange={(mode) => change((old) => ({ ...old, mode }))}
        />
        {byTier && <Classifier catalog={catalog} change={change} />}
      </div>
      {problem && <p role="alert">Chưa lưu được: {problem}</p>}
      {auto.mode === "tiers" ? <Tiers catalog={catalog} change={change} /> : <Rules catalog={catalog} change={change} />}
    </>
  );
}
