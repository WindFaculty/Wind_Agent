import { defineLive, useLive, type ExtensionEvent, type Hook, type McpServer, type Skill } from "@/shared/api";

const sameSkill = (a: Pick<Skill, "name" | "source">, b: Pick<Skill, "name" | "source">) =>
  a.name === b.name && a.source === b.source;

function put<T>(list: T[], entry: T, same: (other: T) => boolean): T[] {
  const at = list.findIndex(same);
  return at < 0 ? [...list, entry] : list.with(at, entry);
}

export function applySkillEvent(skills: Skill[], event: ExtensionEvent, workspaceId: string): Skill[] {
  if (event.type !== "skill.updated" && event.type !== "skill.removed") return skills;
  if (event.data.workspace_id !== workspaceId) return skills;
  if (event.type === "skill.updated") {
    const { skill } = event.data;
    return put(skills, skill, (other) => sameSkill(other, skill));
  }
  const gone = event.data;
  return skills.filter((skill) => !sameSkill(skill, gone));
}

export function applyMcpEvent(servers: McpServer[], event: ExtensionEvent): McpServer[] {
  if (event.type === "mcp.updated") return put(servers, event.data, (other) => other.server_id === event.data.server_id);
  if (event.type === "mcp.removed") return servers.filter((server) => server.server_id !== event.data.server_id);
  return servers;
}

/** Hooks of the user carry no project. */
export function applyHookEvent(hooks: Hook[], event: ExtensionEvent, workspaceId: string): Hook[] {
  if (event.type !== "hook.updated" && event.type !== "hook.removed") return hooks;
  const { workspace_id } = event.data;
  if (workspace_id !== undefined && workspace_id !== workspaceId) return hooks;
  if (event.type === "hook.removed") {
    const { hook_id } = event.data;
    return hooks.filter((hook) => hook.hook_id !== hook_id);
  }
  const { hook } = event.data;
  return put(hooks, hook, (other) => other.hook_id === hook.hook_id);
}

const skillLive = defineLive<string, Skill[], "extension">({
  key: (workspaceId) => workspaceId,
  topic: () => "extension",
  load: async (client, workspace_id) => {
    const { items, watermark } = await client.skill.list({ workspace_id });
    return { data: items, watermark };
  },
  apply: applySkillEvent,
});

const mcpLive = defineLive<null, McpServer[], "extension">({
  key: () => "",
  topic: () => "extension",
  load: async (client) => {
    const { items, watermark } = await client.mcp.list();
    return { data: items, watermark };
  },
  apply: applyMcpEvent,
});

const hookLive = defineLive<string, { hooks: Hook[]; warnings: string[] }, "extension">({
  key: (workspaceId) => workspaceId,
  topic: () => "extension",
  load: async (client, workspace_id) => {
    const { items, warnings, watermark } = await client.hook.list({ workspace_id });
    return { data: { hooks: items, warnings }, watermark };
  },
  apply: (data, event, workspaceId) => {
    const hooks = applyHookEvent(data.hooks, event, workspaceId);
    return hooks === data.hooks ? data : { ...data, hooks };
  },
});

/** Hooks of the user and of a project, with problems in the files that declare them. */
export const useHooks = (workspaceId: string) => useLive(hookLive, workspaceId);
/** Skills that a project can use. */
export const useSkills = (workspaceId: string) => useLive(skillLive, workspaceId);
export const useMcpServers = () => useLive(mcpLive, null);
