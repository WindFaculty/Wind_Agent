import type { HealthState, ModelCatalogEntry, ModelRef } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { AUTO_MODEL, modelOptionValue } from "../chat/turnFormat";

export interface PickerEntry {
  value: string;
  ref: ModelRef;
  label: string;
  auto: boolean;
  tags: string[];
  health: HealthState;
  disabled: boolean;
  disabledReason?: string;
}

export interface PickerGroup {
  key: string;
  label: string;
  auto: boolean;
  entries: PickerEntry[];
}

export function formatRetryClock(ms: number): string {
  const date = new Date(ms);
  const hours = String(date.getHours()).padStart(2, "0");
  const minutes = String(date.getMinutes()).padStart(2, "0");
  return `${hours}:${minutes}`;
}

/** Open models stay visible but cannot be picked until the breaker cools down. */
export function pausedReason(state: HealthState, retryAtMs: number | undefined): string | undefined {
  if (state !== "open") return undefined;
  return retryAtMs === undefined
    ? vi.models.picker.paused
    : vi.models.picker.pausedUntil(formatRetryClock(Number(retryAtMs)));
}

const HEALTH_DOT: Record<HealthState, string> = {
  healthy: "health-healthy",
  degraded: "health-degraded",
  open: "health-open",
  unknown: "health-unknown",
};

export function healthDotClass(state: HealthState): string {
  return HEALTH_DOT[state];
}

/** "Tự động" first, then full model names grouped by provider. */
export function pickerGroups(
  models: readonly ModelCatalogEntry[],
): PickerGroup[] {
  const auto: PickerGroup = {
    key: "auto",
    label: "",
    auto: true,
    entries: [
      {
        value: modelOptionValue(AUTO_MODEL),
        ref: AUTO_MODEL,
        label: vi.chat.modelAuto,
        auto: true,
        tags: [],
        health: "unknown",
        disabled: false,
      },
    ],
  };
  const groups: PickerGroup[] = [auto];
  const byProvider = new Map<string, PickerGroup>();
  for (const model of models) {
    let group = byProvider.get(model.provider_id);
    if (!group) {
      group = {
        key: `provider:${model.provider_id}`,
        label: model.provider_id,
        auto: false,
        entries: [],
      };
      byProvider.set(model.provider_id, group);
      groups.push(group);
    }
    const health = model.health?.state ?? "unknown";
    const tags: string[] = [];
    if (model.free === true) tags.push(vi.chat.modelFree);
    if (model.local === true) tags.push(vi.chat.modelLocal);
    const disabledReason = pausedReason(health, model.health?.retry_at_ms);
    group.entries.push({
      value: modelOptionValue({
        provider_id: model.provider_id,
        model_id: model.model_id,
      }),
      ref: { provider_id: model.provider_id, model_id: model.model_id },
      label: model.display_name,
      auto: false,
      tags,
      health,
      disabled: health === "open",
      ...(disabledReason === undefined ? {} : { disabledReason }),
    });
  }
  return groups;
}

export function pickerEntry(
  groups: readonly PickerGroup[],
  value: string,
): PickerEntry | undefined {
  for (const group of groups) {
    const entry = group.entries.find((candidate) => candidate.value === value);
    if (entry) return entry;
  }
  return undefined;
}
