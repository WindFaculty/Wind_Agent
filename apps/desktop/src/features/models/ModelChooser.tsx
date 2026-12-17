import { Check, ListFilter, Search, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { vi } from "../../i18n/vi";
import { filterChoices, parseModelRefKey, type ModelChoice } from "./autoModel";
import { ProviderLogo } from "./ProviderLogo";

export function ModelChooser({ title, choices, current, empty, onPick, onClose }: {
  title: string;
  choices: ModelChoice[];
  current?: string;
  empty?: string;
  onPick: (value: string) => void;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const listId = useId();
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const results = filterChoices(choices, query);
  const active = results[index];

  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    element.querySelector("input")?.focus();
    return () => element.close();
  }, []);

  useEffect(() => {
    dialog.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [index, query]);

  function choose(choice: ModelChoice) {
    onPick(choice.value);
    dialog.current?.close();
  }

  function source(choice: ModelChoice) {
    const modelId = parseModelRefKey(choice.value)?.model_id;
    return modelId && modelId !== choice.label ? `${choice.provider} / ${modelId}` : choice.provider;
  }

  return (
    <dialog
      ref={dialog}
      className="model-chooser"
      aria-label={title}
      onClose={onClose}
      onClick={(event) => {
        if (event.target === event.currentTarget) event.currentTarget.close();
      }}
      onKeyDown={(event) => event.stopPropagation()}
    >
      <div className="model-chooser-body">
        <header>
          <h3>{title}</h3>
          <button type="button" className="ghost icon-button" aria-label={vi.models.closePicker}
            onClick={() => dialog.current?.close()}>
            <X size={16} aria-hidden="true" />
          </button>
        </header>
        <div className="model-search">
          <Search size={16} aria-hidden="true" />
          <input
            role="combobox"
            aria-label={vi.models.search}
            aria-controls={listId}
            aria-expanded="true"
            aria-autocomplete="list"
            aria-activedescendant={active ? `${listId}-${index}` : undefined}
            placeholder={vi.models.searchPlaceholder}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setIndex(0);
            }}
            onKeyDown={(event) => {
              if (event.nativeEvent.isComposing) return;
              if (event.key === "Enter" && active) choose(active);
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                const delta = event.key === "ArrowDown" ? 1 : -1;
                setIndex(Math.max(0, Math.min(index + delta, results.length - 1)));
              }
            }}
          />
          <small>{results.length}</small>
        </div>
        <ul id={listId} role="listbox" aria-label={title}>
          {results.map((choice, i) => (
            <li key={choice.value} id={`${listId}-${i}`} role="option"
              aria-selected={index === i} onMouseDown={(event) => event.preventDefault()}
              onClick={() => choose(choice)}>
              {choice.provider
                ? <ProviderLogo id={choice.provider} />
                : <ListFilter size={18} aria-hidden="true" />}
              <span className="model-choice-name">
                <strong>{choice.label}</strong>
                {choice.provider && <small>{source(choice)}</small>}
              </span>
              {choice.local || choice.free ? (
                <span className="model-tag">{choice.local ? vi.chat.modelLocal : vi.chat.modelFree}</span>
              ) : null}
              {choice.value === current && <Check size={16} aria-hidden="true" />}
            </li>
          ))}
        </ul>
        {!results.length && (
          <p className="muted" role="status">{choices.length ? vi.models.noModels : empty}</p>
        )}
      </div>
    </dialog>
  );
}
