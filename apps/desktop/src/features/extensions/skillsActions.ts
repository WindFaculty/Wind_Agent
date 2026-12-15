import type {
  SkillInstallPreview,
  SkillSource,
  SkillSummary,
  SkillsConfirmInstallParams,
  SkillsSetEnabledParams,
  SkillsUpsertParams,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { RpcCallError } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";

export const SKILL_SOURCE_ORDER: SkillSource[] = [
  "workspace_agents",
  "workspace_claude",
  "profile",
  "bundled",
];

const INVALID_PREFIX = "[invalid] ";

export function parseInvalidSkillReason(description: string): string | null {
  if (!description.startsWith(INVALID_PREFIX)) return null;
  return description.slice(INVALID_PREFIX.length).trim() || vi.common.unknownError;
}

export function isInvalidSkill(skill: SkillSummary): boolean {
  return parseInvalidSkillReason(skill.description) !== null;
}

export function winningSkillSource(
  skill: SkillSummary,
  allSkills: readonly SkillSummary[],
): SkillSource | undefined {
  if (!skill.shadowed) return undefined;
  return allSkills.find(
    (candidate) =>
      candidate.name === skill.name &&
      candidate.source !== skill.source &&
      !candidate.shadowed &&
      !isInvalidSkill(candidate),
  )?.source;
}

export function canConfirmSkillInstall(preview: SkillInstallPreview): boolean {
  const skillMd = preview.files.find((file) => {
    const lower = file.path.replaceAll("\\", "/").toLowerCase();
    return lower === "skill.md" || lower.endsWith("/skill.md");
  });
  if (!skillMd || skillMd.binary || skillMd.content === undefined) return false;
  for (const file of preview.files) {
    if (file.script && (file.binary || file.content === undefined)) return false;
  }
  return true;
}

/**
 * The edit form cannot prefill the existing body (SkillSummary has none and
 * there is no host read), so an edit may only be saved once the user has
 * re-entered a body; otherwise saving would silently wipe the instructions.
 */
export function canSubmitSkill(editing: boolean, body: string): boolean {
  return !editing || body.trim().length > 0;
}

export function skillsErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof RpcCallError) {
    if (error.data?.code === "skill_exists") {
      return vi.skills.skillExistsError(error.data.name);
    }
    if (error.message.trim().length > 0) return error.message;
  }
  return fallback;
}

export async function listSkills(
  host: Pick<HostClient, "call">,
  workspaceId: string,
): Promise<SkillSummary[]> {
  const result = await host.call("skills/list", { workspace_id: workspaceId });
  return result.skills;
}

export async function setSkillEnabled(
  host: Pick<HostClient, "call">,
  params: SkillsSetEnabledParams,
): Promise<void> {
  await host.call("skills/set_enabled", params);
}

export async function previewSkillInstall(
  host: Pick<HostClient, "call">,
  sourceUrl: string,
): Promise<SkillInstallPreview> {
  return host.call("skills/install", { source_url: sourceUrl.trim() });
}

export async function confirmSkillInstall(
  host: Pick<HostClient, "call">,
  params: SkillsConfirmInstallParams,
  pending?: { current: boolean },
): Promise<boolean> {
  if (pending?.current) return false;
  if (pending) pending.current = true;
  try {
    await host.call("skills/confirm_install", params);
    return true;
  } finally {
    if (pending) pending.current = false;
  }
}

export async function upsertUserSkill(
  host: Pick<HostClient, "call">,
  params: SkillsUpsertParams,
): Promise<void> {
  await host.call("skills/upsert", params);
}

export async function removeUserSkill(
  host: Pick<HostClient, "call">,
  name: string,
): Promise<void> {
  await host.call("skills/remove", { name });
}
