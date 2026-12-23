import { ChevronUp, X } from "lucide-react";
import { useState, type DragEvent } from "react";
import { chatModels, unusable, useModelName, type Catalog } from "@/entities/catalog";
import { modelKey, sameModel } from "@/shared/lib/model";
import { IconButton } from "@/shared/ui/Button";
import type { Change } from "./AutoModelPanel";
import css from "./AutoModel.module.css";
import { moveModel, placeModel, removeModel, type Spot, type TierId } from "./edit";

const TIERS: readonly (readonly [TierId, string, string])[] = [
  ["light", "Nhẹ", "Đổi tên, dịch, tóm tắt, sửa nhỏ"],
  ["standard", "Tiêu chuẩn", "Viết mã và sửa lỗi thông thường"],
  ["strong", "Mạnh", "Lập kế hoạch, kiến trúc, lỗi khó"],
  ["fallback", "Dự phòng", "Dùng khi cả mức đó đều lỗi"],
];

export function Tiers({ catalog, change }: { catalog: Catalog; change: Change }) {
  const nameOf = useModelName();
  const [dragged, setDragged] = useState<Spot>();
  const [over, setOver] = useState<Spot>();
  const { tiers } = catalog.auto;
  const models = chatModels(catalog);
  const edit = (next: (old: typeof tiers) => typeof tiers) => change((auto) => ({ ...auto, tiers: next(auto.tiers) }));
  const isOver = ({ tier, index }: Spot) => over?.tier === tier && over.index === index;

  const target = (spot: Spot) => ({
    onDragOver: (event: DragEvent) => {
      if (!dragged) return;
      event.preventDefault();
      event.stopPropagation();
      if (!isOver(spot)) setOver(spot);
    },
    onDrop: (event: DragEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (dragged) edit((old) => moveModel(old, dragged, spot));
      setDragged(undefined);
      setOver(undefined);
    },
    "data-over": (dragged && isOver(spot)) || undefined,
  });

  return (
    <section>
      <p>
        Mỗi yêu cầu được xếp vào một mức. Gateway dùng model trên cùng của mức đó, lỗi thì xuống model kế tiếp. Kéo model
        để đổi mức hoặc thứ tự.
      </p>
      <div className={css.tiers}>
        {TIERS.map(([tier, title, use]) => {
          const list = tiers[tier];
          return (
            <section key={tier} aria-label={title} {...target({ tier, index: list.length })}>
              <h2>{title}</h2>
              <p className={css.muted}>{use}</p>
              <ol>
                {list.map((model, index) => {
                  const reason = unusable(catalog, model);
                  const name = nameOf(model);
                  return (
                    <li
                      key={modelKey(model)}
                      draggable
                      onDragStart={(event) => {
                        event.dataTransfer.effectAllowed = "move";
                        event.dataTransfer.setData("text/plain", name);
                        setDragged({ tier, index });
                      }}
                      onDragEnd={() => {
                        setDragged(undefined);
                        setOver(undefined);
                      }}
                      {...target({ tier, index })}
                    >
                      <div>
                        {name}
                        {reason && <p className={css.muted}>Bỏ qua, {reason}</p>}
                      </div>
                      <IconButton
                        label={`Đưa ${name} lên`}
                        disabled={index === 0}
                        onClick={() => edit((old) => placeModel(old, model, { tier, index: index - 1 }))}
                      >
                        <ChevronUp aria-hidden />
                      </IconButton>
                      <IconButton
                        label={`Bỏ ${name} khỏi mức ${title}`}
                        onClick={() => edit((old) => removeModel(old, { tier, index }))}
                      >
                        <X aria-hidden />
                      </IconButton>
                    </li>
                  );
                })}
              </ol>
              <select
                aria-label={`Thêm model vào mức ${title}`}
                value=""
                onChange={(event) => {
                  const model = models.find((entry) => modelKey(entry) === event.target.value);
                  if (!model) return;
                  const { provider_id, model_id } = model;
                  edit((old) => placeModel(old, { provider_id, model_id }, { tier, index: old[tier].length }));
                }}
              >
                <option value="">Thêm model</option>
                {models
                  .filter((model) => !list.some((other) => sameModel(other, model)))
                  .map((model) => (
                    <option key={modelKey(model)} value={modelKey(model)}>
                      {model.display_name}
                    </option>
                  ))}
              </select>
            </section>
          );
        })}
      </div>
    </section>
  );
}
