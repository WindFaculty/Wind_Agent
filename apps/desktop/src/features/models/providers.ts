import type { AuthKind, Protocol } from "../../generated/protocol";

export interface ProviderFormValues {
  id: string;
  name: string;
  protocol: Protocol;
  base_url: string;
  auth: AuthKind;
}

export type ProviderFormErrors = Partial<Record<keyof ProviderFormValues, string>>;

export const PROVIDER_ID_PATTERN = /^[a-z0-9._-]{1,64}$/;

const PROTOCOLS: readonly Protocol[] = ["openai_chat", "openai_responses", "anthropic_messages"];
const AUTH_KINDS: readonly AuthKind[] = ["bearer", "x-api-key"];

function isLoopback(hostname: string): boolean {
  const host = hostname.replace(/^\[|\]$/g, "").toLowerCase();
  return host === "localhost" || host === "127.0.0.1" || host === "::1";
}

export function isAllowedBaseUrl(value: string): boolean {
  let url: URL;
  try {
    url = new URL(value.trim());
  } catch {
    return false;
  }
  if (url.protocol === "https:") return true;
  return url.protocol === "http:" && isLoopback(url.hostname);
}

/** Returns field error *keys* so the component can render localized text. */
export function validateProviderForm(values: ProviderFormValues): ProviderFormErrors {
  const errors: ProviderFormErrors = {};
  if (!PROVIDER_ID_PATTERN.test(values.id)) errors.id = "formInvalidId";
  if (values.name.trim().length === 0) errors.name = "formInvalidName";
  if (!PROTOCOLS.includes(values.protocol)) errors.protocol = "formInvalidProtocol";
  if (!isAllowedBaseUrl(values.base_url)) errors.base_url = "formInvalidUrl";
  if (!AUTH_KINDS.includes(values.auth)) errors.auth = "formInvalidProtocol";
  return errors;
}
