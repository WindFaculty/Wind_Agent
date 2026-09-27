/**
 * Hand-written wire types for the Tauri commands the renderer consumes.
 *
 * These are transcribed from the Rust side, not generated. Every field below
 * cites the line it came from, because a binding that drifts from the producer
 * fails at runtime with no compiler to catch it.
 *
 * Why not `ts-rs`: all 30 commands return `serde_json::Value`
 * (`apps/desktop-app/src/main.rs`), so a derive macro emits `any` for the whole
 * surface unless every command signature is rewritten. Five commands build
 * their payload as a `json!` literal, which no derive macro can see into at
 * all -- including `app_status`, the single most-consumed payload in the app.
 * The remaining structs live in three crates, one of them `wind-runtime`, so
 * deriving would pull a proc-macro into the crate that ships inside the host.
 * See `docs/adr/ADR-021-desktop-ui-react.md`.
 */

export interface AppStatus {
  /** `core.channel().as_str()` */
  channel: string;
  /** `core.badge()` */
  badge: string;
  /** `wind_desktop_app::APP_VERSION` */
  version: string;
  /** `core.build_digest()` */
  build_digest: string;
  /** `core.pipe_name()` */
  pipe: string;
  /** `core.app_data_dir().display().to_string()` */
  data_dir: string;
  /** `core.settings().workspace_root` -- `Option<String>`, so null when unset. */
  workspace_root: string | null;
  /** `core.settings().budget_usd` */
  budget_usd: number;
  /** `core.settings().model` */
  model: string;
  /** `core.settings().recording_profile` */
  recording_profile: string;
  /** `core.config_revision()` -- `Option<String>`, so null when no workspace. */
  config_revision: string | null;
}

/**
 * The commands the renderer is allowed to call, mapped to their return type.
 *
 * `src/lib/invoke.ts` is generic over `keyof CommandMap`, so a typo in a
 * command name is a compile error. The Rust side asserts in the other
 * direction: every name here must be a real `#[tauri::command]`.
 */
export interface CommandMap {
  /** `apps/desktop-app/src/main.rs:43-58` */
  app_status: AppStatus;
}
