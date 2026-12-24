import { expect, test } from "bun:test";
import { domainFiles, registerDomain } from "../scripts/new-domain";

const cargo = `[workspace]
members = [
    "crates/domains/agent/api",
    "crates/domains/note/core",
    "crates/edge/rpc",
]

[workspace.dependencies]
windagent-agent = { path = "crates/agent" }
windagent-note = { path = "crates/domains/note/core" }
`;

test("a new domain is listed once, in order", () => {
  const once = registerDomain(cargo, "goal");
  expect(once).toContain(`    "crates/domains/agent/api",
    "crates/domains/goal/api",
    "crates/domains/goal/core",
    "crates/domains/note/core",`);
  expect(once).toContain(`windagent-goal = { path = "crates/domains/goal/core" }\nwindagent-note`);
  expect(registerDomain(once, "goal")).toBe(once);
});

test("line endings survive", () => {
  const crlf = cargo.replaceAll("\n", "\r\n");
  expect(registerDomain(crlf, "goal").replaceAll("\r\n", "")).not.toContain("\n");
});

test("an api crate that exists is left alone", () => {
  expect(Object.keys(domainFiles("goal", true)).some((path) => path.includes("/api/"))).toBe(false);
  expect(domainFiles("goal", false)["crates/domains/goal/core/src/service.rs"]).toContain("pub struct Goal {");
});
