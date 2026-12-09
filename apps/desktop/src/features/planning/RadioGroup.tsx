import { type KeyboardEvent, type ReactNode, useId } from "react";

export function activateOnEnter(event: KeyboardEvent<HTMLInputElement>): void {
  if (event.key === "Enter") {
    event.preventDefault();
    event.currentTarget.click();
  }
}

export function RadioGroup<T extends string>({
  label, options, value, onChange, disabled, title, prefix,
}: {
  label: string;
  options: Record<T, string>;
  value?: T;
  onChange: (value: T) => void;
  disabled?: boolean;
  title?: string;
  prefix?: ReactNode;
}) {
  const name = useId();
  return (
    <fieldset className="session-radio-group" aria-label={label} disabled={disabled} title={title}>
      {prefix}
      {(Object.keys(options) as T[]).map((option) => (
        <label key={option}>
          <input
            type="radio"
            name={name}
            value={option}
            checked={value === option}
            onChange={() => onChange(option)}
            onKeyDown={activateOnEnter}
          />
          <span>{options[option]}</span>
        </label>
      ))}
    </fieldset>
  );
}
