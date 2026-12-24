#!/usr/bin/env bun
/**
 * Tạo khung một miền: `bun run new:domain <tên>`.
 *
 * Sinh `crates/domains/<tên>/{api,core}` biên dịch được ngay và khai vào
 * Cargo.toml. Crate api có sẵn thì giữ nguyên. Việc nối vào host làm bằng tay
 * theo docs/contributing/new-domain.html, vì host chỉ được khai phụ thuộc khi đã dùng.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { root } from "./arch/workspace";

const pascal = (name: string) => name.replace(/(^|_)([a-z])/g, (_, _sep, letter: string) => letter.toUpperCase());

const manifest = (name: string, description: string, dependencies: string[], dev: string[] = []) =>
  [
    "[package]",
    `name = "${name}"`,
    "version.workspace = true",
    "edition.workspace = true",
    "rust-version.workspace = true",
    "publish.workspace = true",
    `description = "${description}"`,
    "",
    "[dependencies]",
    ...dependencies,
    ...(dev.length ? ["", "[dev-dependencies]", ...dev] : []),
    "",
  ].join("\n");

/** Tệp của miền mới, theo đường dẫn từ gốc repo. */
export function domainFiles(name: string, hasApi: boolean): Record<string, string> {
  const type = pascal(name);
  const crate = `windagent_${name}`;
  const base = `crates/domains/${name}`;
  const api = {
    [`${base}/api/Cargo.toml`]: manifest(`windagent-${name}-api`, `Types of the ${name} domain.`, [
      "schemars.workspace = true",
      "serde.workspace = true",
      'windagent-types = { path = "../../../foundation/types" }',
    ]),
    [`${base}/api/src/lib.rs`]: `//! Types of the ${name} domain that other crates may use.\n`,
  };
  const core = {
    [`${base}/core/Cargo.toml`]: manifest(
      `windagent-${name}`,
      `The ${name} domain.`,
      ["serde_json.workspace = true", `windagent-${name}-api = { path = "../api" }`],
    ),
    [`${base}/core/src/lib.rs`]: `//! The ${name} domain. [\`${type}\`] is the whole of it for the program around
//! it, which answers through [\`${type}Host\`].

mod host;
mod service;

pub use host::${type}Host;
pub use service::${type};
`,
    [`${base}/core/src/host.rs`]: `use serde_json::Value;

/// What the domain asks of the program around it.
pub trait ${type}Host: Send + Sync + 'static {
    fn log(&self, event: &str, data: Value);
}
`,
    [`${base}/core/src/service.rs`]: `use std::sync::Arc;

use serde_json::json;

use crate::${type}Host;

pub struct ${type} {
    host: Arc<dyn ${type}Host>,
}

impl ${type} {
    pub fn open(host: Arc<dyn ${type}Host>) -> Arc<Self> {
        host.log("${name}_opened", json!({}));
        Arc::new(Self { host })
    }

    #[must_use]
    pub fn host(&self) -> &Arc<dyn ${type}Host> {
        &self.host
    }
}
`,
    [`${base}/core/tests/service.rs`]: `use std::sync::{Arc, Mutex};

use serde_json::Value;
use ${crate}::{${type}, ${type}Host};

#[derive(Default)]
struct TestHost {
    events: Mutex<Vec<String>>,
}

impl ${type}Host for TestHost {
    fn log(&self, event: &str, _data: Value) {
        self.events.lock().expect("events").push(event.to_string());
    }
}

#[test]
fn opening_is_logged() {
    let host = Arc::new(TestHost::default());
    ${type}::open(host.clone());
    assert_eq!(*host.events.lock().expect("events"), ["${name}_opened"]);
}
`,
  };
  return hasApi ? core : { ...api, ...core };
}

/** Cargo.toml gốc có thêm các crate của miền, danh sách giữ thứ tự chữ cái. */
export function registerDomain(cargo: string, name: string): string {
  const newline = cargo.includes("\r\n") ? "\r\n" : "\n";
  const lines = cargo.split(newline);
  const insert = (line: string, group: string) => {
    if (lines.includes(line)) return;
    const members = lines.flatMap((text, index) => (text.startsWith(group) ? [index] : []));
    const after = members.filter((index) => lines[index]! < line).at(-1);
    lines.splice(after === undefined ? members[0]! : after + 1, 0, line);
  };
  insert(`    "crates/domains/${name}/api",`, '    "crates/domains/');
  insert(`    "crates/domains/${name}/core",`, '    "crates/domains/');
  insert(`windagent-${name} = { path = "crates/domains/${name}/core" }`, "windagent-");
  return lines.join(newline);
}

if (import.meta.main) {
  const name = process.argv[2] ?? "";
  if (!/^[a-z][a-z0-9]*$/.test(name)) {
    console.error("Cách dùng: bun run new:domain <tên>, tên là một từ chữ thường, ví dụ memory.");
    process.exit(1);
  }
  const base = join(root, "crates", "domains", name);
  if (existsSync(join(base, "core"))) {
    console.error(`Miền ${name} đã có crates/domains/${name}/core.`);
    process.exit(1);
  }
  const files = domainFiles(name, existsSync(join(base, "api")));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
    console.log(`tạo ${path}`);
  }
  const cargo = join(root, "Cargo.toml");
  writeFileSync(cargo, registerDomain(readFileSync(cargo, "utf8"), name));
  console.log(`
Kiểm khung:   cargo test -p windagent-${name}
Bước tiếp:    docs/contributing/new-domain.html, từ mục "Dời mã".`);
}
