import { Check, ChevronDown, Search } from "lucide-react";
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { vi } from "../i18n/vi";

export type SelectTone = "accent" | "success" | "warn" | "danger" | "muted";
export type SelectSize = "sm" | "md";
export type SelectVariant = "default" | "ghost";

export interface SelectOption<T extends string = string> {
  value: T;
  label: string;
  description?: string;
  icon?: ReactNode;
  badge?: string;
  tone?: SelectTone;
  disabled?: boolean;
  dividerBefore?: boolean;
  title?: string;
  testId?: string;
  dataAttrs?: Record<string, string | undefined>;
}

export interface SelectGroup<T extends string = string> {
  label: string;
  options: readonly SelectOption<T>[];
}

export type SelectItem<T extends string = string> = SelectOption<T> | SelectGroup<T>;

export interface SelectProps<T extends string = string> {
  value: T;
  onChange: (value: T) => void;
  options: readonly SelectItem<T>[];
  id?: string;
  placeholder?: string;
  disabled?: boolean;
  size?: SelectSize;
  variant?: SelectVariant;
  searchable?: boolean | "auto";
  searchPlaceholder?: string;
  emptyText?: string;
  align?: "start" | "end";
  className?: string;
  menuClassName?: string;
  title?: string;
  "aria-label"?: string;
  "aria-labelledby"?: string;
  "aria-describedby"?: string;
  "aria-invalid"?: boolean;
  "data-testid"?: string;
  onOpenChange?: (open: boolean) => void;
}

export interface MenuPosition {
  top?: number;
  bottom?: number;
  left: number;
  minWidth: number;
  maxWidth: number;
  maxHeight: number;
  placement: "bottom" | "top";
}

export function isSelectGroup<T extends string>(
  item: SelectItem<T>,
): item is SelectGroup<T> {
  return "options" in item;
}

export function flattenSelectItems<T extends string>(
  items: readonly SelectItem<T>[],
): SelectOption<T>[] {
  const flat: SelectOption<T>[] = [];
  for (const item of items) {
    if (isSelectGroup(item)) {
      for (const option of item.options) flat.push(option);
    } else {
      flat.push(item);
    }
  }
  return flat;
}

/** Accent-insensitive normalization for Vietnamese & ASCII typeahead/search. */
export function normalizeSearchText(text: string): string {
  return text
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/đ/g, "d")
    .replace(/Đ/g, "d")
    .toLowerCase()
    .trim();
}

export function filterSelectItems<T extends string>(
  items: readonly SelectItem<T>[],
  rawQuery: string,
): SelectItem<T>[] {
  const query = normalizeSearchText(rawQuery);
  if (!query) return [...items];
  const matches = (option: SelectOption<T>) => {
    const label = normalizeSearchText(option.label);
    if (label.includes(query)) return true;
    if (option.description && normalizeSearchText(option.description).includes(query)) return true;
    if (option.badge && normalizeSearchText(option.badge).includes(query)) return true;
    return false;
  };
  const next: SelectItem<T>[] = [];
  for (const item of items) {
    if (isSelectGroup(item)) {
      const groupMatches = normalizeSearchText(item.label).includes(query);
      const filtered = groupMatches ? item.options : item.options.filter(matches);
      if (filtered.length > 0) next.push({ label: item.label, options: filtered });
    } else if (matches(item)) {
      next.push(item);
    }
  }
  return next;
}

export function findNextEnabledIndex<T extends string>(
  options: readonly SelectOption<T>[],
  fromIndex: number,
  direction: 1 | -1,
): number {
  const total = options.length;
  if (total === 0) return -1;
  let index = fromIndex;
  for (let step = 0; step < total; step++) {
    index = (index + direction + total) % total;
    if (!options[index]?.disabled) return index;
  }
  return -1;
}

export function findBoundaryEnabledIndex<T extends string>(
  options: readonly SelectOption<T>[],
  boundary: "first" | "last",
): number {
  if (boundary === "first") {
    return options.findIndex((option) => !option.disabled);
  }
  for (let i = options.length - 1; i >= 0; i--) {
    if (!options[i]?.disabled) return i;
  }
  return -1;
}

export function findTypeaheadIndex<T extends string>(
  options: readonly SelectOption<T>[],
  query: string,
  startFrom: number,
): number {
  const needle = normalizeSearchText(query);
  if (!needle || options.length === 0) return -1;
  const total = options.length;
  for (let offset = 0; offset < total; offset++) {
    const index = (startFrom + offset) % total;
    const option = options[index];
    if (!option || option.disabled) continue;
    if (normalizeSearchText(option.label).startsWith(needle)) return index;
  }
  for (let offset = 0; offset < total; offset++) {
    const index = (startFrom + offset) % total;
    const option = options[index];
    if (!option || option.disabled) continue;
    if (normalizeSearchText(option.label).includes(needle)) return index;
  }
  return -1;
}

export function computeMenuPosition(
  triggerRect: Pick<DOMRect, "top" | "bottom" | "left" | "right" | "width">,
  viewportWidth: number,
  viewportHeight: number,
  align: "start" | "end" = "start",
  preferredMaxHeight = 296,
): MenuPosition {
  const gap = 6;
  const edge = 8;
  const minWidth = Math.max(triggerRect.width, 136);
  const maxWidth = Math.max(minWidth, Math.min(Math.max(triggerRect.width, 320), viewportWidth - edge * 2));
  const spaceBelow = viewportHeight - triggerRect.bottom - gap - edge;
  const spaceAbove = triggerRect.top - gap - edge;
  const openAbove = spaceBelow < Math.min(preferredMaxHeight, 210) && spaceAbove > spaceBelow;
  const availableHeight = Math.max(120, Math.min(preferredMaxHeight, openAbove ? spaceAbove : spaceBelow));

  const targetLeft = align === "end" ? triggerRect.right - minWidth : triggerRect.left;
  const clampedLeft = Math.max(edge, Math.min(targetLeft, viewportWidth - minWidth - edge));

  if (openAbove) {
    return {
      bottom: Math.max(edge, viewportHeight - triggerRect.top + gap),
      left: clampedLeft,
      minWidth,
      maxWidth,
      maxHeight: availableHeight,
      placement: "top",
    };
  }
  return {
    top: Math.max(edge, triggerRect.bottom + gap),
    left: clampedLeft,
    minWidth,
    maxWidth,
    maxHeight: availableHeight,
    placement: "bottom",
  };
}

export function Select<T extends string = string>({
  value,
  onChange,
  options,
  id,
  placeholder,
  disabled = false,
  size = "md",
  variant = "default",
  searchable = "auto",
  searchPlaceholder,
  emptyText,
  align = "start",
  className,
  menuClassName,
  title,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  "aria-describedby": ariaDescribedBy,
  "aria-invalid": ariaInvalid,
  "data-testid": testId,
  onOpenChange,
}: SelectProps<T>) {
  const listId = useId();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const typeaheadRef = useRef<{ buffer: string; timer?: ReturnType<typeof setTimeout> }>({
    buffer: "",
  });

  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [highlightedIndex, setHighlightedIndex] = useState(-1);
  const [position, setPosition] = useState<MenuPosition | null>(null);

  const allOptions = useMemo(() => flattenSelectItems(options), [options]);
  const showSearch = searchable === true || (searchable === "auto" && allOptions.length >= 10);
  const filteredItems = useMemo(
    () => (showSearch && query ? filterSelectItems(options, query) : options),
    [options, query, showSearch],
  );
  const visibleOptions = useMemo(() => flattenSelectItems(filteredItems), [filteredItems]);
  const selectedOption = useMemo(
    () => allOptions.find((option) => option.value === value),
    [allOptions, value],
  );

  const setOpenState = useCallback(
    (next: boolean) => {
      setOpen(next);
      onOpenChange?.(next);
    },
    [onOpenChange],
  );

  const closeMenu = useCallback(
    (restoreFocus: boolean) => {
      setOpenState(false);
      setQuery("");
      if (restoreFocus) {
        triggerRef.current?.focus();
      }
    },
    [setOpenState],
  );

  const openMenu = useCallback(
    (preferredIndex?: number) => {
      if (disabled) return;
      const selectedIdx = allOptions.findIndex((option) => option.value === value && !option.disabled);
      const fallback = findBoundaryEnabledIndex(allOptions, "first");
      setQuery("");
      setHighlightedIndex(preferredIndex ?? (selectedIdx >= 0 ? selectedIdx : fallback));
      setOpenState(true);
    },
    [allOptions, disabled, setOpenState, value],
  );

  const selectOption = useCallback(
    (option: SelectOption<T>) => {
      if (option.disabled) return;
      if (option.value !== value) {
        onChange(option.value);
      }
      closeMenu(true);
    },
    [closeMenu, onChange, value],
  );

  const updatePosition = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger || typeof window === "undefined") return;
    const rect = trigger.getBoundingClientRect();
    setPosition(computeMenuPosition(rect, window.innerWidth, window.innerHeight, align));
  }, [align]);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition, visibleOptions.length]);

  useEffect(() => {
    if (!open) return;
    if (showSearch) {
      requestAnimationFrame(() => searchInputRef.current?.focus());
    }
  }, [open, showSearch]);

  useEffect(() => {
    if (!open || highlightedIndex < 0) return;
    const activeEl = popoverRef.current?.querySelector<HTMLElement>(
      `[data-select-index="${highlightedIndex}"]`,
    );
    activeEl?.scrollIntoView({ block: "nearest" });
  }, [highlightedIndex, open]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target)) return;
      if (popoverRef.current?.contains(target)) return;
      const wrappingLabel = triggerRef.current?.closest("label");
      if (wrappingLabel?.contains(target)) return;
      if (id && target instanceof Element && target.closest(`label[for="${CSS.escape(id)}"]`)) {
        return;
      }
      closeMenu(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeMenu(true);
      }
    };
    const onScroll = (event: Event) => {
      const target = event.target as Node | null;
      if (target && popoverRef.current?.contains(target)) return;
      updatePosition();
    };
    const onResize = () => updatePosition();
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
    };
  }, [closeMenu, id, open, updatePosition]);

  useEffect(() => {
    const typeahead = typeaheadRef.current;
    return () => {
      if (typeahead.timer) clearTimeout(typeahead.timer);
    };
  }, []);

  function pushTypeahead(char: string, list: readonly SelectOption<T>[], selectDirectly: boolean) {
    const state = typeaheadRef.current;
    if (state.timer) clearTimeout(state.timer);
    state.buffer += char;
    state.timer = setTimeout(() => {
      state.buffer = "";
    }, 550);
    const startFrom = selectDirectly
      ? Math.max(0, list.findIndex((option) => option.value === value) + 1)
      : Math.max(0, highlightedIndex);
    const match = findTypeaheadIndex(list, state.buffer, startFrom);
    if (match < 0) return;
    const matched = list[match];
    if (!matched) return;
    if (selectDirectly) {
      if (matched.value !== value) onChange(matched.value);
    } else {
      setHighlightedIndex(match);
    }
  }

  function handleMenuKeyDown(event: KeyboardEvent<HTMLElement>, fromSearch = false) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeMenu(true);
      return;
    }
    if (event.key === "Tab") {
      closeMenu(false);
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setHighlightedIndex((current) => findNextEnabledIndex(visibleOptions, current, 1));
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setHighlightedIndex((current) =>
        findNextEnabledIndex(visibleOptions, current < 0 ? 0 : current, -1),
      );
      return;
    }
    if (!fromSearch && event.key === "Home") {
      event.preventDefault();
      setHighlightedIndex(findBoundaryEnabledIndex(visibleOptions, "first"));
      return;
    }
    if (!fromSearch && event.key === "End") {
      event.preventDefault();
      setHighlightedIndex(findBoundaryEnabledIndex(visibleOptions, "last"));
      return;
    }
    if (event.key === "Enter" || (!fromSearch && event.key === " ")) {
      event.preventDefault();
      const target = visibleOptions[highlightedIndex];
      if (target) selectOption(target);
      return;
    }
    if (!fromSearch && event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      pushTypeahead(event.key, visibleOptions, false);
    }
  }

  function handleTriggerKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (disabled) return;
    if (open) {
      handleMenuKeyDown(event, false);
      return;
    }
    if (event.key === "ArrowDown" || event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      openMenu();
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      const selectedIdx = allOptions.findIndex((option) => option.value === value && !option.disabled);
      openMenu(selectedIdx >= 0 ? selectedIdx : findBoundaryEnabledIndex(allOptions, "last"));
      return;
    }
    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      pushTypeahead(event.key, allOptions, true);
    }
  }

  const activeOptionId =
    open && highlightedIndex >= 0 && visibleOptions[highlightedIndex]
      ? `${listId}-opt-${highlightedIndex}`
      : undefined;

  const portalHost =
    open && typeof document !== "undefined"
      ? triggerRef.current?.closest("dialog") ?? document.body
      : null;

  let flatCursor = 0;

  function renderOptionRow(option: SelectOption<T>) {
    const index = flatCursor++;
    const isSelected = option.value === value;
    const isHighlighted = index === highlightedIndex;
    const optionClasses = [
      "ui-select-option",
      isHighlighted ? "is-highlighted" : "",
      isSelected ? "is-selected" : "",
      option.disabled ? "is-disabled" : "",
    ]
      .filter(Boolean)
      .join(" ");

    return (
      <div key={`${option.value}-${index}`}>
        {option.dividerBefore ? <div className="ui-select-divider" role="separator" /> : null}
        <button
          type="button"
          id={`${listId}-opt-${index}`}
          role="option"
          aria-selected={isSelected}
          aria-disabled={option.disabled || undefined}
          disabled={option.disabled}
          tabIndex={-1}
          className={optionClasses}
          title={option.title}
          data-select-index={index}
          data-value={option.value}
          data-testid={option.testId}
          {...option.dataAttrs}
          onMouseEnter={() => {
            if (!option.disabled) setHighlightedIndex(index);
          }}
          onMouseDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
          }}
          onClick={(event) => {
            event.stopPropagation();
            selectOption(option);
          }}
        >
          {option.tone ? (
            <span className="ui-select-dot" data-tone={option.tone} aria-hidden="true" />
          ) : null}
          {option.icon ? (
            <span className="ui-select-option-icon" aria-hidden="true">
              {option.icon}
            </span>
          ) : null}
          <span className="ui-select-option-text">
            <span className="ui-select-option-label">{option.label}</span>
            {option.description ? (
              <span className="ui-select-option-desc">{option.description}</span>
            ) : null}
          </span>
          {option.badge ? <span className="ui-select-badge">{option.badge}</span> : null}
          <span className="ui-select-check" aria-hidden="true">
            {isSelected ? <Check size={14} strokeWidth={2.3} /> : null}
          </span>
        </button>
      </div>
    );
  }

  const triggerClasses = [
    "ui-select-trigger",
    `ui-select-${size}`,
    variant === "ghost" ? "ui-select-ghost" : "",
    open ? "is-open" : "",
    !selectedOption && placeholder ? "is-placeholder" : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  const displayLabel = selectedOption?.label ?? placeholder ?? "";
  const popoverClasses = ["ui-select-popover", menuClassName ?? ""].filter(Boolean).join(" ");

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        role="combobox"
        className={triggerClasses}
        disabled={disabled}
        title={title ?? selectedOption?.title ?? (displayLabel || undefined)}
        aria-label={ariaLabel}
        aria-labelledby={ariaLabelledBy}
        aria-describedby={ariaDescribedBy}
        aria-invalid={ariaInvalid || undefined}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={activeOptionId}
        data-testid={testId}
        data-value={value}
        onClick={() => {
          if (open) closeMenu(false);
          else openMenu();
        }}
        onKeyDown={handleTriggerKeyDown}
      >
        {selectedOption?.tone ? (
          <span className="ui-select-dot" data-tone={selectedOption.tone} aria-hidden="true" />
        ) : null}
        {selectedOption?.icon ? (
          <span className="ui-select-trigger-icon" aria-hidden="true">
            {selectedOption.icon}
          </span>
        ) : null}
        <span className="ui-select-value">{displayLabel}</span>
        {selectedOption?.badge ? (
          <span className="ui-select-badge">{selectedOption.badge}</span>
        ) : null}
        <ChevronDown
          size={size === "sm" ? 14 : 15}
          className="ui-select-chevron"
          aria-hidden="true"
        />
      </button>

      {open && portalHost && position
        ? createPortal(
            <div
              ref={popoverRef}
              className={popoverClasses}
              data-placement={position.placement}
              style={{
                top: position.top,
                bottom: position.bottom,
                left: position.left,
                minWidth: position.minWidth,
                maxWidth: position.maxWidth,
              }}
              onMouseDown={(event) => event.stopPropagation()}
              onClick={(event) => event.stopPropagation()}
            >
              {showSearch ? (
                <div className="ui-select-search">
                  <Search size={14} aria-hidden="true" />
                  <input
                    ref={searchInputRef}
                    type="text"
                    value={query}
                    placeholder={searchPlaceholder ?? vi.common.selectSearch}
                    aria-label={searchPlaceholder ?? vi.common.selectSearch}
                    onChange={(event) => {
                      const nextQuery = event.target.value;
                      setQuery(nextQuery);
                      const nextVisible = flattenSelectItems(
                        nextQuery ? filterSelectItems(options, nextQuery) : options,
                      );
                      setHighlightedIndex(findBoundaryEnabledIndex(nextVisible, "first"));
                    }}
                    onKeyDown={(event) => handleMenuKeyDown(event, true)}
                  />
                </div>
              ) : null}
              <div
                id={listId}
                role="listbox"
                aria-label={ariaLabel}
                aria-labelledby={ariaLabelledBy}
                className="ui-select-list"
                style={{ maxHeight: position.maxHeight - (showSearch ? 44 : 0) }}
              >
                {visibleOptions.length === 0 ? (
                  <p className="ui-select-empty" role="status">
                    {emptyText ?? vi.common.selectEmpty}
                  </p>
                ) : (
                  filteredItems.map((item, groupIdx) =>
                    isSelectGroup(item) ? (
                      <div
                        key={`group-${item.label}-${groupIdx}`}
                        role="group"
                        aria-label={item.label}
                        className="ui-select-group"
                      >
                        <div className="ui-select-group-label">{item.label}</div>
                        {item.options.map((option) => renderOptionRow(option))}
                      </div>
                    ) : (
                      renderOptionRow(item)
                    ),
                  )
                )}
              </div>
            </div>,
            portalHost,
          )
        : null}
    </>
  );
}
