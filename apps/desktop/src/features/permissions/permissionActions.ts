import type {
  PermissionCategory,
  PermissionDecision,
  PermissionRespondParams,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import type { PermissionRequested } from "../../state/sessionStore";

/** Builds the response verbatim; the approval token is opaque to the UI. */
export function permissionParams(
  request: PermissionRequested,
  decision: PermissionDecision,
): PermissionRespondParams {
  return {
    request_id: request.request_id,
    approval_token: request.approval_token,
    decision,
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
  host: HostClient,
  request: PermissionRequested,
  decision: PermissionDecision,
): Promise<void> {
  await host.call("permission/respond", permissionParams(request, decision));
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
