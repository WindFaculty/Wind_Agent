/** In-memory workspace used by the mock host; never shipped to Tauri builds. */

export const MOCK_MARKER = "windagent-mock-host";
export const FIXTURE_ROOT = "C:\\WindAgent\\demo-workspace";
export const SECOND_FIXTURE_ROOT = "C:\\WindAgent\\acme-api";

export interface FixtureFile {
  path: string;
  content: string;
}

const mainTs = `import { createServer } from "./app";
import { Queue } from "./queue";

const queue = new Queue<string>();
queue.push("build");
queue.push("test");

const server = createServer({ port: 4310, queue });
server.start();

console.log("WindAgent demo ready");
`;

const appTs = `import type { Queue } from "./queue";

export interface ServerOptions {
  port: number;
  queue: Queue<string>;
}

export function createServer(options: ServerOptions) {
  const jobs: string[] = [];

  return {
    start() {
      jobs.push(...options.queue.drain());
      return { port: options.port, jobs };
    },
  };
}
`;

const queueTs = `/** Small FIFO queue used by the demo workspace. */
export class Queue<T> {
  private readonly items: T[] = [];

  push(item: T): void {
    this.items.push(item);
  }

  drain(): T[] {
    return this.items.splice(0, this.items.length);
  }

  get size(): number {
    return this.items.length;
  }
}
`;

const chatTsx = `import { useState } from "react";

export function Chat() {
  const [message, setMessage] = useState("");

  return (
    <section>
      <h2>Chat</h2>
      <input value={message} onChange={(event) => setMessage(event.target.value)} />
    </section>
  );
}
`;

const libRs = `use std::collections::VecDeque;

#[derive(Default)]
pub struct JobQueue {
    pending: VecDeque<String>,
}

impl JobQueue {
    pub fn push(&mut self, job: impl Into<String>) {
        self.pending.push_back(job.into());
    }

    pub fn run_next(&mut self) -> Option<String> {
        self.pending.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::JobQueue;

    #[test]
    fn queue_is_fifo() {
        let mut queue = JobQueue::default();
        queue.push("a");
        queue.push("b");
        assert_eq!(queue.run_next().as_deref(), Some("a"));
    }
}
`;

const stylesCss = `:root {
  color-scheme: light dark;
  font-family: system-ui, sans-serif;
}

.chat {
  display: grid;
  gap: 0.75rem;
  padding: 1rem;
}
`;

const readme = `# Demo workspace

Workspace mẫu cho WindAgent V2. Nó chứa đủ loại tệp để thử cây tệp, editor và chat.

## Cấu trúc

- \`src/\` — mã TypeScript
- \`crates/engine/\` — mã Rust
- \`docs/\` — tài liệu Markdown
- \`config/\` — cấu hình JSON
- \`scripts/\` — script shell và Python

\`.env\` là tệp bí mật và \`dist/\` bị bỏ qua.
`;

const packageJson = `{
  "name": "demo-workspace",
  "private": true,
  "type": "module",
  "scripts": {
    "build": "tsc && vite build",
    "test": "bun test"
  }
}
`;

const tsconfig = `{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "strict": true
  },
  "include": ["src"]
}
`;

const cargoToml = `[package]
name = "engine"
version = "0.1.0"
edition = "2024"

[dependencies]
`;

const architecture = `# Kiến trúc

Agent đọc tệp qua Workspace Engine, ghi thay đổi thành ChangeSet và phát sự kiện
\`session/update\` cho giao diện.

## Luồng

1. Người dùng gửi prompt.
2. Agent gọi model và công cụ.
3. Kết quả được ghi thành ChangeSet.
`;

const settingsJson = `{
  "model": "nvidia/minimaxai/minimax-m3.1-flash",
  "maxSteps": 200,
  "commandTimeoutSeconds": 120,
  "language": "vi"
}
`;

const deploySh = `#!/usr/bin/env bash
set -euo pipefail

echo "Building WindAgent demo"
bun install --frozen-lockfile
bun run build
`;

const pickPy = `from pathlib import Path


def pick(root: str) -> list[str]:
    return [str(path) for path in Path(root).glob("**/*.ts")]


if __name__ == "__main__":
    print(pick("."))
`;

const notesYaml = `title: Ghi chú demo
owner: windagent
tags:
  - mcp
  - workspace
enabled: true
`;

const bundleJs = `/* generated – ignored by .gitignore */
globalThis.__DEMO_BUNDLE__ = true;
`;

const envFile = `WINDAGENT_DEMO_KEY=sk-demo-not-a-real-secret
API_BASE_URL=https://example.invalid
`;

export const FIXTURE_FILES: FixtureFile[] = [
  { path: ".env", content: envFile },
  { path: "README.md", content: readme },
  { path: "package.json", content: packageJson },
  { path: "tsconfig.json", content: tsconfig },
  { path: "src/main.ts", content: mainTs },
  { path: "src/app.ts", content: appTs },
  { path: "src/queue.ts", content: queueTs },
  { path: "src/styles.css", content: stylesCss },
  { path: "src/components/Chat.tsx", content: chatTsx },
  { path: "crates/engine/src/lib.rs", content: libRs },
  { path: "crates/engine/Cargo.toml", content: cargoToml },
  { path: "docs/architecture.md", content: architecture },
  { path: "config/settings.json", content: settingsJson },
  { path: "scripts/deploy.sh", content: deploySh },
  { path: "scripts/pick.py", content: pickPy },
  { path: "data/notes.yaml", content: notesYaml },
  { path: "dist/bundle.js", content: bundleJs },
];

const SECRET_NAMES = new Set([".env", ".npmrc", "id_rsa", "credentials.json"]);

export function isSecretPath(path: string): boolean {
  const name = path.split("/").pop() ?? path;
  return (
    SECRET_NAMES.has(name) || name.endsWith(".pem") || name.endsWith(".key") || path.includes("secrets/")
  );
}

export const AGENT_REPLY = `## Phân tích nhanh

Tôi đã đọc yêu cầu và xem qua workspace. Dưới đây là tóm tắt:

- Cấu trúc thư mục rõ ràng.
- Có \`src/main.ts\` và \`crates/engine/src/lib.rs\`.
- Tệp \`.env\` được đánh dấu bí mật.

\`\`\`ts
export function greet(name: string): string {
  return \`Xin chào \${name}\`;
}
\`\`\`

Tiếp theo tôi sẽ kiểm tra các bài kiểm thử và cập nhật ChangeSet.`;
