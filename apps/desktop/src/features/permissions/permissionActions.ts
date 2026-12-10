import type {
  PermissionCategory,
  PermissionDecision,
  PermissionRespondParams,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import type { PermissionRequested } from "../../state/sessionStore";

// Mirrors REASON_EXTERNAL_TOOL / REASON_EXTERNAL_AGENT in crates/policy/src/decision.rs.
// The agent loop maps a decision's reason to `summary` and its details to
// `paths`, so an MCP tool ask carries the tool reason and a "server/tool"
// path, while an external-agent spawn ask carries the spawn reason and the
// bare agent name. Only MCP tool asks may be remembered.
const REASON_EXTERNAL_TOOL =
  "Công cụ MCP này có thể thay đổi dữ liệu hoặc gọi dịch vụ ngoài nên cần bạn xác nhận.";

export function canRememberPermission(request: PermissionRequested): boolean {
  if (request.category !== "external_agent") return false;
  return (
    request.summary === REASON_EXTERNAL_TOOL ||
    request.paths.some((path) => /^[^/\s]+\/.+$/.test(path.trim()))
  );
}

/** Builds the response verbatim; the approval token is opaque to the UI. */
export function permissionParams(
  request: PermissionRequested,
  decision: PermissionDecision,
  remember = false,
): PermissionRespondParams {
  return {
    request_id: request.request_id,
    approval_token: request.approval_token,
    decision,
    ...(decision === "allow_once" && remember && canRememberPermission(request)
      ? { remember: true }
      : {}),
  };
}

export type PermissionErrorKind = "invalid" | "expired" | "other";

export function permissionErrorKind(error: unknown): PermissionErrorKind {
  if (error instanceof RpcCallError) {
    if (error.data?.code === "approval_invalid") return "invalid";
    if (error.data?.code === "approval_expired") return "expired";
  }
  return "other";
}

export async function answerPermission(
  host: Pick<HostClient, "call">,
  request: PermissionRequested,
  decision: PermissionDecision,
  remember = false,
): Promise<void> {
  await host.call("permission/respond", permissionParams(request, decision, remember));
}

export type BrowserPermissionCategory =
  | "browser_submit"
  | "browser_credential"
  | "browser_download";

export interface BrowserAskDetails {
  category: BrowserPermissionCategory;
  categoryLabel: string;
  reason: string;
  origin?: string;
  action: string;
  extraPaths: string[];
}

export function isBrowserPermissionCategory(
  category: PermissionCategory,
): category is BrowserPermissionCategory {
  return (
    category === "browser_submit" ||
    category === "browser_credential" ||
    category === "browser_download"
  );
}

function tryHttpOrigin(value: string): string | undefined {
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  try {
    const url = new URL(trimmed);
    if (url.protocol === "http:" || url.protocol === "https:") return url.origin;
  } catch {
    return undefined;
  }
  return undefined;
}

/** Extracts plain Vietnamese reason, page origin, and element/action for browser asks. */
export function browserAskDetails(request: PermissionRequested): BrowserAskDetails | null {
  if (!isBrowserPermissionCategory(request.category)) return null;
  const category = request.category;
  const categoryLabel = vi.permissions.categories[category];
  const reason =
    request.summary.trim().length > 0
      ? request.summary.trim()
      : vi.permissions.browserDefaults[category];

  if (category === "browser_download") {
    let origin: string | undefined;
    let urlValue: string | undefined;
    let filename: string | undefined;
    const extraPaths: string[] = [];
    for (const entry of request.paths) {
      const parsedOrigin = tryHttpOrigin(entry);
      if (parsedOrigin && urlValue === undefined) {
        origin = parsedOrigin;
        urlValue = entry;
      } else if (filename === undefined && entry.trim().length > 0) {
        filename = entry.trim();
      } else if (entry.trim().length > 0) {
        extraPaths.push(entry);
      }
    }
    const action = filename ?? urlValue ?? vi.permissions.browserDefaultAction[category];
    return {
      category,
      categoryLabel,
      reason,
      ...(origin === undefined ? {} : { origin }),
      action,
      extraPaths,
    };
  }

  const first = request.paths[0]?.trim();
  const second = request.paths[1]?.trim();
  const origin = first && first.length > 0 ? (tryHttpOrigin(first) ?? first) : undefined;
  const action =
    second && second.length > 0 ? second : vi.permissions.browserDefaultAction[category];
  return {
    category,
    categoryLabel,
    reason,
    ...(origin === undefined ? {} : { origin }),
    action,
    extraPaths: request.paths.slice(2),
  };
}
