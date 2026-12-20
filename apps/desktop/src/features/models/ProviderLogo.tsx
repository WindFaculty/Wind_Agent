import { Blocks } from "lucide-react";
import { CODEX_ID } from "./providers";

const brands = new Set([
  "anthropic",
  "nvidia",
  "ollama",
  "openai",
  "openrouter",
  "gemini",
  "exa",
  "opencode",
]);

function resolveBrand(id: string): string | undefined {
  if (id === CODEX_ID) return "openai";
  if (brands.has(id)) return id;
  if (id === "opencode-go" || id === "opencode-zen") return "opencode";
  if (id === "google" || id.startsWith("google-") || id.startsWith("gemini-")) return "gemini";
  return undefined;
}

/** Decorative only. Model and provider names remain visible next to the mark. */
export function ProviderLogo({ id }: { id: string }) {
  const brand = resolveBrand(id);
  return (
    <span className="provider-logo" data-brand={brand} aria-hidden="true">
      {brand ? null : <Blocks size="65%" />}
    </span>
  );
}
