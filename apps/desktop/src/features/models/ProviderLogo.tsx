import { Blocks } from "lucide-react";

const brands = new Set(["anthropic", "nvidia", "ollama", "openai", "openrouter", "gemini", "exa"]);

/** Decorative only. Model and provider names remain visible next to the mark. */
export function ProviderLogo({ id }: { id: string }) {
  const brand = brands.has(id) ? id : undefined;
  return (
    <span className="provider-logo" data-brand={brand} aria-hidden="true">
      {brand ? null : <Blocks size="65%" />}
    </span>
  );
}
