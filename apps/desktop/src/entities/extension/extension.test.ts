import { expect, test } from "bun:test";
import type { Hook, McpServer, Skill } from "@/shared/api";
import { applyHookEvent, applyMcpEvent, applySkillEvent } from ".";

const skill: Skill = { name: "docs", source: "profile", description: "", enabled: true, path: "", shadowed: false };
const server = { server_id: "git", enabled: true } as McpServer;

test("skills change only for their own project and source", () => {
  const off = { ...skill, enabled: false };
  const update = (workspace_id: string) => ({ type: "skill.updated", data: { skill: off, workspace_id } }) as const;
  expect(applySkillEvent([skill], update("w1"), "w1")).toEqual([off]);
  expect(applySkillEvent([skill], update("w2"), "w1")).toEqual([skill]);
  const gone = { type: "skill.removed", data: { name: "docs", source: "bundled", workspace_id: "w1" } } as const;
  expect(applySkillEvent([skill], gone, "w1")).toEqual([skill]);
});

test("servers are added, replaced and removed", () => {
  const added = applyMcpEvent([], { type: "mcp.updated", data: server });
  expect(applyMcpEvent(added, { type: "mcp.updated", data: { ...server, enabled: false } })).toHaveLength(1);
  expect(applyMcpEvent(added, { type: "mcp.removed", data: { server_id: "git" } })).toEqual([]);
});

test("hooks of the user change everywhere, hooks of a project only there", () => {
  const hook = { hook_id: "h1", enabled: true } as Hook;
  const off = { ...hook, enabled: false };
  const own = { type: "hook.updated", data: { hook: off } } as const;
  const other = { type: "hook.updated", data: { hook: off, workspace_id: "w2" } } as const;
  expect(applyHookEvent([hook], own, "w1")).toEqual([off]);
  expect(applyHookEvent([hook], other, "w1")).toEqual([hook]);
  expect(applyHookEvent([hook], { type: "hook.removed", data: { hook_id: "h1" } }, "w1")).toEqual([]);
});
