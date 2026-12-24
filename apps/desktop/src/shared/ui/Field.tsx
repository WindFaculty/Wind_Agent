import type { ComponentProps, ReactNode } from "react";
import css from "./Field.module.css";

/** A label above one control. */
export const Field = ({ label, children }: { label: string; children: ReactNode }) => (
  <label className={css.field}>
    <span>{label}</span>
    {children}
  </label>
);

interface SelectProps extends Omit<ComponentProps<"select">, "value" | "onChange"> {
  label: string;
  value: string;
  options: readonly (readonly [value: string, name: string])[];
  onChange(value: string): void;
}

export const SelectField = ({ label, options, onChange, ...props }: SelectProps) => (
  <Field label={label}>
    <select {...props} onChange={(event) => onChange(event.target.value)}>
      {options.map(([value, name]) => (
        <option key={value} value={value}>
          {name}
        </option>
      ))}
    </select>
  </Field>
);
