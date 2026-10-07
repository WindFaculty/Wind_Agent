/**
 * Router-local presentation helpers. Feature-owned (no shared edits), so the
 * mapping from domain states to tones/readings lives in exactly one place for
 * all six router pages.
 */
import { compact, relativeAge } from "../../lib/format";
import type { Reading, ToneName } from "../../shared/types/common";
import { reading, unavailable } from "../../shared/types/common";
import type { CredentialState, ProviderHealth, ProviderKind, RequestResult } from "../../shared/types/router";
import type { IconName } from "../../shared/ui";

export const PROVIDER_KIND_ICON: Record<ProviderKind, IconName> = {
  openrouter: "layers",
  openai: "circle",
  anthropic: "shield",
  google: "cloud",
  local: "server",
  custom: "package",
};

export const PROVIDER_KIND_OPTIONS: { label: string; value: ProviderKind }[] = [
  { label: "OpenRouter", value: "openrouter" },
  { label: "OpenAI", value: "openai" },
  { label: "Anthropic", value: "anthropic" },
  { label: "Google", value: "google" },
  { label: "Local", value: "local" },
  { label: "Custom", value: "custom" },
];

export function healthTone(health: ProviderHealth): ToneName {
  if (health === "healthy") return "ok";
  if (health === "degraded") return "warn";
  if (health === "offline") return "bad";
  return "neutral";
}

export function credentialTone(state: CredentialState): ToneName {
  if (state === "healthy") return "ok";
  if (state === "rate_limited") return "warn";
  if (state === "missing") return "bad";
  return "neutral";
}

export function resultTone(result: RequestResult): ToneName {
  if (result === "success") return "ok";
  if (result === "error") return "bad";
  return "neutral";
}

/** Null means "the backend could not measure this", which renders as unknown. */
export function readNum(value: number | null, reason: string): Reading<number> {
  return value == null ? unavailable(reason) : reading(value);
}

/** Unix-millisecond timestamps; `relativeAge` wants Unix seconds. */
export function since(millis: number | null, neverLabel = "never"): string {
  if (millis == null) return neverLabel;
  return relativeAge(String(Math.floor(millis / 1000)));
}

export function timestamp(millis: number): string {
  return new Date(millis).toLocaleString();
}

export function usd(value: number): string {
  return `$${compact(value)}`;
}

export function truncate(text: string, max = 4000): string {
  if (text.length <= max) return text;
  return `${text.slice(0, max)}\n… truncated (${text.length - max} more characters)`;
}
