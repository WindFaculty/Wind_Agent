import { expect, test } from "bun:test";
import type { McpServer } from "@/shared/api";
import { toInput } from "./mcp";

test("turning a server off sends the names of its secrets, never a value", () => {
  const server = {
    server_id: "git",
    enabled: true,
    transport: { type: "stdio", command: "npx", args: ["-y", "git"], env: [{ name: "TOKEN", has_value: true }] },
  } as unknown as McpServer;
  expect(toInput(server, false)).toEqual({
    server_id: "git",
    enabled: false,
    transport: { type: "stdio", command: "npx", args: ["-y", "git"], env: ["TOKEN"] },
  });
});
