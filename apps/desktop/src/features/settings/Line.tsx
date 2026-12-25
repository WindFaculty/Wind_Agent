import { Switch } from "@/shared/ui/Switch";
import css from "./Settings.module.css";

/** One setting that is on or off. */
export const Line = ({ label, on, onChange }: { label: string; on: boolean; onChange(on: boolean): void }) => (
  <div className={css.line}>
    <span aria-hidden>{label}</span>
    <Switch label={label} on={on} onChange={onChange} />
  </div>
);
