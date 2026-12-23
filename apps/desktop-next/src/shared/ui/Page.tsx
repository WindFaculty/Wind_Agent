import type { ReactNode } from "react";
import css from "./Page.module.css";

/** Title of a full page view, what it is for, and its main control on the right. */
export const PageHead = ({ title, lead, children }: { title: string; lead?: ReactNode; children?: ReactNode }) => (
  <header className={css.head}>
    <div>
      <h1>{title}</h1>
      {lead && <p>{lead}</p>}
    </div>
    {children}
  </header>
);

interface TabsProps<T extends string> {
  label: string;
  value: T;
  options: readonly (readonly [NoInfer<T>, string])[];
  onChange(value: NoInfer<T>): void;
}

export const Tabs = <T extends string>({ label, value, options, onChange }: TabsProps<T>) => (
  <nav className={css.tabs} aria-label={label}>
    {options.map(([key, name]) => (
      <button key={key} type="button" aria-current={key === value ? "page" : undefined} onClick={() => onChange(key)}>
        {name}
      </button>
    ))}
  </nav>
);
