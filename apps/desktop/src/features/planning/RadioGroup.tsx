import { type KeyboardEvent, type ReactNode, useId } from "react";

export function activateOnEnter(event: KeyboardEvent<HTMLInputElement>): void {
  if (event.key === "Enter") {
    event.preventDefault();
    event.currentTarget.click();
  }
}

/** Next tab index for ArrowLeft/ArrowRight (wrapping), or null for other keys. */
export function arrowTabIndex(key: string, index: number, count: number): number | null {
  if (count <= 0) return null;
  if (key !== "ArrowLeft" && key !== "ArrowRight") return null;
  return (index + (key === "ArrowRight" ? 1 : -1) + count) % count;
}

export function RadioGroup<T extends string>({
  label, options, value, onChange, disabled, disabledOptions, title, prefix,
}: {
  label: string;
  options: Partial<Record<T, string>>;
  value?: T;
  onChange: (value: T) => void;
  disabled?: boolean;
  disabledOptions?: readonly T[];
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
            disabled={disabledOptions?.includes(option)}
            onChange={() => onChange(option)}
            onKeyDown={activateOnEnter}
          />
          <span>{options[option]}</span>
        </label>
      ))}
    </fieldset>
  );
}
