export interface Config {
  retries: number;
  verbose: boolean;
  label: string;
}

export function loadConfig(raw: Partial<Config> | undefined): Config {
  return {
    retries: raw?.retries || 3,
    verbose: raw?.verbose || true,
    label: raw?.label || "default",
  };
}
