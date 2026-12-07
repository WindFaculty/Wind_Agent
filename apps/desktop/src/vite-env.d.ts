/// <reference types="vite/client" />

declare const __WINDAGENT_MOCK__: boolean;

interface ImportMetaEnv {
  readonly VITE_WINDAGENT_MOCK?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
