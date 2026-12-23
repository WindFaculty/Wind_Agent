/**
 * Files of a workspace: a small sample tree kept in memory. A save changes the
 * file and its version, records a change set and tells `workspace:<id>` which
 * paths changed.
 */
import type {
  FileEncoding,
  FileListEntry,
  FileVersion,
  LineEnding,
  LineRange,
} from "../../generated/types";
import { fail, invalid } from "../fail";
import { pageSize } from "../page";
import type { Handlers, MockHost } from "../server";
import { MOCK_WORKSPACE_ID, type Store } from "../state";

export interface FileRecord {
  path: string;
  content: string;
  version: FileVersion;
  encoding: FileEncoding;
  eol: LineEnding;
  has_bom: boolean;
  secret: boolean;
  ignored: boolean;
}

interface FilesByWorkspace {
  /** Workspace id to path to file. */
  files: Map<string, Map<string, FileRecord>>;
}

const states = new WeakMap<Store, FilesByWorkspace>();

function stateOf(store: Store): FilesByWorkspace {
  let state = states.get(store);
  if (!state) {
    state = { files: new Map() };
    states.set(store, state);
  }
  return state;
}

function workspaceFiles(store: Store, workspaceId: string): Map<string, FileRecord> {
  const { files } = stateOf(store);
  let map = files.get(workspaceId);
  if (!map) {
    map = new Map();
    files.set(workspaceId, map);
  }
  return map;
}

const encoder = new TextEncoder();

/**
 * A 64-character hex fingerprint of the content. It is not SHA-256; it only
 * has to change whenever the content changes, so that `expected_version`
 * catches a save made on an old copy.
 */
export function digest(text: string): string {
  let out = "";
  for (let lane = 0; lane < 8; lane++) {
    let hash = (0x811c9dc5 ^ Math.imul(lane + 1, 0x9e3779b1)) >>> 0;
    for (let at = 0; at < text.length; at++) {
      hash ^= text.charCodeAt(at) + lane;
      hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    out += hash.toString(16).padStart(8, "0");
  }
  return out;
}

function versionOf(content: string, mtimeMs: number): FileVersion {
  return { sha256: digest(content), size: encoder.encode(content).length, mtime_ms: mtimeMs };
}

/** Path as the API shows it: forward slashes, no leading `./` or `/`. */
function cleanPath(path: string): string {
  const clean = path
    .trim()
    .replaceAll("\\", "/")
    .replace(/^\.\/+/, "")
    .replace(/^\/+/, "")
    .replace(/\/+$/, "");
  if (!clean) invalid("path", "Đường dẫn tệp không được để trống.");
  if (clean.split("/").some((part) => part === ".." || part === ".")) {
    invalid("path", "Đường dẫn không được chứa `..`.");
  }
  return clean;
}

export function readFileContent(store: Store, workspaceId: string, path: string): string | undefined {
  return stateOf(store).files.get(workspaceId)?.get(path)?.content;
}

export function fileVersionAt(store: Store, workspaceId: string, path: string): FileVersion | undefined {
  return stateOf(store).files.get(workspaceId)?.get(path)?.version;
}

/** Replaces the content without a change set; used when a checkpoint is restored or a change reverted. */
export function restoreFileContent(
  store: Store,
  workspaceId: string,
  path: string,
  content: string,
): FileVersion {
  const map = workspaceFiles(store, workspaceId);
  const existing = map.get(path);
  const version = versionOf(content, store.now());
  if (existing) {
    existing.content = content;
    existing.version = version;
    return version;
  }
  map.set(path, {
    path,
    content,
    version,
    encoding: "utf8",
    eol: "lf",
    has_bom: false,
    secret: false,
    ignored: false,
  });
  return version;
}

/** Drops a file without a change set; used when a created file is reverted. */
export function removeFileContent(store: Store, workspaceId: string, path: string): void {
  stateOf(store).files.get(workspaceId)?.delete(path);
}

export function seedFiles(store: Store): void {
  const map = workspaceFiles(store, MOCK_WORKSPACE_ID);
  const put = (path: string, content: string, flags: Partial<Pick<FileRecord, "secret" | "ignored">> = {}) => {
    map.set(path, {
      path,
      content,
      version: versionOf(content, store.now() - 3_600_000),
      encoding: "utf8",
      eol: "lf",
      has_bom: false,
      secret: flags.secret ?? false,
      ignored: flags.ignored ?? false,
    });
  };

  put(
    "README.md",
    [
      "# WindAgent V2",
      "",
      "Ứng dụng lập trình đa model: giao việc bằng lời, theo dõi worker và duyệt việc rủi ro ở một chỗ.",
      "",
      "## Chạy thử",
      "",
      "```bash",
      "bun install",
      "bun run dev",
      "```",
      "",
      "Tài liệu bắt đầu từ `docs/index.html`.",
      "",
    ].join("\n"),
  );
  put(
    "package.json",
    `${JSON.stringify(
      {
        name: "wind-agent",
        private: true,
        type: "module",
        scripts: { dev: "bun run dev", test: "bun test", check: "bun run check" },
      },
      null,
      2,
    )}\n`,
  );
  put(
    "docs/khao-sat.md",
    [
      "# Khảo sát giao diện cũ",
      "",
      "Giao diện hiện tại có 11 mục ở thanh bên. Năm trang mới thay thế như sau.",
      "",
      "## Giữ lại",
      "",
      "- Cây thư mục, thêm chế độ xem mặc định",
      "- Chat với agent, thẻ xin quyền, danh sách bước",
      "- Gateway: provider, model, auto model, nhật ký",
      "",
      "## Bỏ",
      "",
      "- Thanh bên 11 mục, gộp còn 5 trang: Thư mục, Agent, Quản lý, Máy ảo, Gateway",
      "- Các màn hình cấu hình rải rác, gom vào Cài đặt",
      "",
      "## Ghi chú",
      "",
      "Trợ lý ảo mở từ thanh trên cùng ở mọi trang và không chiếm chỗ của trang.",
      "",
    ].join("\n"),
  );
  put(
    "docs/ke-hoach.html",
    [
      "<!doctype html>",
      '<html lang="vi">',
      "<head>",
      '  <meta charset="utf-8">',
      "  <title>Kế hoạch làm lại giao diện</title>",
      "  <style>",
      '    body{margin:0;padding:40px 7%;font-family:"Be Vietnam Pro",sans-serif;color:#1c2430;background:#f8fafc;line-height:1.65}',
      "    h1{font-size:32px;line-height:1.15;margin:0 0 10px}",
      "    h2{font-size:19px;margin:30px 0 6px}",
      "    p{margin:0 0 10px;max-width:66ch}",
      "  </style>",
      "</head>",
      "<body>",
      "  <h1>Làm lại giao diện Wind Agent</h1>",
      "  <p>Thay giao diện 11 mục bằng 5 trang: Thư mục, Agent, Quản lý, Máy ảo và Gateway.</p>",
      "  <h2>Kết quả cần đạt</h2>",
      "  <ul>",
      "    <li>Mở file HTML là thấy ngay trang web, không thấy mã.</li>",
      "    <li>Xem được agent đang làm gì mà không cần đọc nhật ký.</li>",
      "    <li>Mọi yêu cầu xin quyền nằm ở một chỗ.</li>",
      "  </ul>",
      "  <h2>Các bước</h2>",
      "  <p>Khảo sát giao diện cũ, dựng khung 5 trang, nối dữ liệu thật, kiểm tra và sửa lỗi.</p>",
      "</body>",
      "</html>",
      "",
    ].join("\n"),
  );
  put(
    "web/index.html",
    [
      "<!doctype html>",
      '<html lang="vi">',
      "<head>",
      '  <meta charset="utf-8">',
      "  <title>Wind Agent</title>",
      "  <style>",
      '    body{margin:0;font-family:"Be Vietnam Pro",sans-serif;color:#e6f4f8;background:#0a1d26;line-height:1.6}',
      "    .top{background:#11485c;padding:56px 7% 64px}",
      "    h1{font-size:44px;line-height:1.08;margin:0 0 16px}",
      "    .top p{font-size:18px;max-width:44ch;margin:0 0 26px}",
      "    a{display:inline-block;background:#a9dbe8;color:#0a1d26;padding:12px 22px;border-radius:99px;text-decoration:none}",
      "    .three{display:grid;grid-template-columns:repeat(auto-fit,minmax(190px,1fr));gap:30px;padding:44px 7%}",
      "  </style>",
      "</head>",
      "<body>",
      '  <div class="top">',
      "    <h1>Giao việc bằng lời, xem kết quả ngay</h1>",
      "    <p>Bạn nói điều mình cần. Agent chính lập kế hoạch, chia việc cho worker và mang kết quả về một màn hình.</p>",
      '    <a href="docs/ke-hoach.html">Xem kế hoạch</a>',
      "  </div>",
      '  <div class="three">',
      "    <div><h2>Nói hoặc gõ</h2><p>Trao đổi liên tục như một cuộc gọi, bản chữ hiện song song.</p></div>",
      "    <div><h2>Thấy rõ tiến độ</h2><p>Mỗi bước của kế hoạch cho biết worker nào đang làm gì.</p></div>",
      "    <div><h2>Bạn quyết định</h2><p>Việc có rủi ro luôn dừng lại để xin phép.</p></div>",
      "  </div>",
      "</body>",
      "</html>",
      "",
    ].join("\n"),
  );
  put(
    "src/app/AppShell.tsx",
    [
      'import { Rail } from "./Rail";',
      'import { TopBar } from "./TopBar";',
      "",
      "export function AppShell() {",
      "  const Page = usePage();",
      "  return (",
      "    <Shell>",
      "      <TopBar />",
      "      <Rail />",
      "      <Page />",
      "    </Shell>",
      "  );",
      "}",
      "",
    ].join("\n"),
  );
  put(
    "src/app/Rail.tsx",
    [
      'const PAGES = ["thu-muc", "agent", "quan-ly", "may-ao", "gateway"];',
      "",
      "export function Rail() {",
      "  const page = usePage();",
      "  return (",
      '    <nav aria-label="Trang">',
      "      {PAGES.map((id) => (",
      "        <button key={id} aria-current={page === id ? \"page\" : undefined}>",
      "          {id}",
      "        </button>",
      "      ))}",
      "    </nav>",
      "  );",
      "}",
      "",
    ].join("\n"),
  );
  put(
    "src/chat/Composer.tsx",
    [
      "function onKeyDown(event) {",
      '  if (event.key !== "Enter") return;',
      "  // Chờ bộ gõ tiếng Việt chốt chữ",
      "  if (event.isComposing) return;",
      "  event.preventDefault();",
      "  send();",
      "}",
      "",
    ].join("\n"),
  );
  put(
    "src/auth/session.ts",
    [
      "export function refresh(token: string) {",
      "  return client.post('/refresh', { token });",
      "}",
      "",
    ].join("\n"),
  );
  put(
    "src/api/client.ts",
    [
      "export const client = {",
      "  post: async (path: string, body?: unknown) => {",
      `    const res = await fetch(\`/api\${path}\`, { method: "POST", body: JSON.stringify(body) });`,
      "    if (!res.ok) throw new Error(`HTTP ${res.status}`);",
      "    return res.json();",
      "  },",
      "};",
      "",
    ].join("\n"),
  );
  put(
    "src/auth/guard.ts",
    [
      "export function guard(token: string | undefined) {",
      "  if (!token) return refresh();",
      "}",
      "",
    ].join("\n"),
  );
  put(".env", "DEMO_MODE=1\nSESSION_SECRET=gia-lap-khong-phai-khoa-that\n", { secret: true });
  put("dist/bundle.js", "/* bản dựng cũ, đã bỏ qua trong git */\n", { ignored: true });
}

function find(store: Store, workspaceId: string, path: string): FileRecord {
  const record = stateOf(store).files.get(workspaceId)?.get(path);
  if (!record) fail("not_found", "Không tìm thấy tệp.", { path });
  return record;
}

function runningTurnOf(host: MockHost, workspaceId: string): { turn_id: string } | undefined {
  for (const run of host.turns.runs.values()) {
    if (run.record.session.workspace_id === workspaceId) return { turn_id: run.turn.turn_id };
  }
  return undefined;
}

function globToRegExp(glob: string): RegExp {
  let pattern = "";
  for (let at = 0; at < glob.length; at++) {
    const char = glob[at] as string;
    if (char === "*") {
      if (glob[at + 1] === "*") {
        pattern += ".*";
        at++;
      } else {
        pattern += "[^/]*";
      }
    } else if (char === "?") {
      pattern += "[^/]";
    } else {
      pattern += char.replace(/[.+^${}()|[\]\\]/g, "\\$&");
    }
  }
  return new RegExp(`^${pattern}$`);
}

export const fileHandlers = {
  "file.list": (params, { host }) => {
    const base = params.path.trim().replaceAll("\\", "/").replace(/^\.\/+/, "").replace(/\/+$/, "");
    const depth = params.depth;
    const map = stateOf(host.store).files.get(params.workspace_id) ?? new Map<string, FileRecord>();
    const entries = new Map<string, FileListEntry>();
    for (const record of map.values()) {
      if (base && !record.path.startsWith(`${base}/`)) continue;
      const relative = base ? record.path.slice(base.length + 1) : record.path;
      const parts = relative.split("/");
      for (let level = 1; level < parts.length && level <= depth; level++) {
        const dir = (base ? `${base}/` : "") + parts.slice(0, level).join("/");
        if (!entries.has(dir)) {
          entries.set(dir, { path: dir, kind: "directory", is_secret: false, is_ignored: false });
        }
      }
      if (parts.length <= depth) {
        entries.set(record.path, {
          path: record.path,
          kind: "file",
          is_secret: record.secret,
          is_ignored: record.ignored,
        });
      }
    }
    const sorted = [...entries.values()].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
    const cursor = params.cursor;
    if (cursor !== undefined && cursor === "") invalid("cursor", "Cursor không hợp lệ.");
    const rest = cursor === undefined ? sorted : sorted.filter((entry) => entry.path > cursor);
    const limit = params.limit ?? 500;
    if (!Number.isInteger(limit) || limit < 1) invalid("limit", "limit phải là số nguyên dương.");
    const size = Math.min(limit, 2000);
    const items = rest.slice(0, size);
    const tail = items.at(-1);
    return {
      items,
      ...(rest.length > size && tail !== undefined && { next_cursor: tail.path }),
      watermark: host.bus.watermark(`workspace:${params.workspace_id}`),
    };
  },
  "file.read": (params, { host }) => {
    const path = cleanPath(params.path);
    const record = find(host.store, params.workspace_id, path);
    if (record.secret) {
      fail("secret_file", "Tệp có thể chứa bí mật nên không đọc được.", { path });
    }
    // Lines keep their own line endings, as the real host returns them.
    const lines = record.content.match(/[^\r\n]*(?:\r\n|\r|\n)|[^\r\n]+$/g) ?? [];
    const total = lines.length;
    const range: LineRange = params.range ?? { start_line: 1, end_line: Math.min(total, 2000) };
    if (range.start_line < 1 || range.end_line < range.start_line) {
      invalid("range", "Khoảng dòng không hợp lệ.");
    }
    const end = Math.min(range.end_line, total);
    const content = range.start_line > total ? "" : lines.slice(range.start_line - 1, end).join("");
    return {
      content,
      version: record.version,
      encoding: record.encoding,
      eol: record.eol,
      has_bom: record.has_bom,
      total_lines: total,
      truncated: range.start_line > 1 || end < total,
      watermark: host.bus.watermark(`workspace:${params.workspace_id}`),
    };
  },
  "file.write": ({ workspace_id, path: rawPath, expected_version, content }, { host }) => {
    const path = cleanPath(rawPath);
    const busy = runningTurnOf(host, workspace_id);
    if (busy) {
      fail("workspace_busy", "Một lượt đang chạy giữ khóa sửa của workspace.", busy);
    }
    const map = workspaceFiles(host.store, workspace_id);
    const existing = map.get(path);
    if (existing?.secret) {
      fail("secret_file", "Tệp có thể chứa bí mật nên không ghi được.", { path });
    }
    if (existing) {
      if (
        expected_version.sha256 !== existing.version.sha256 ||
        expected_version.size !== existing.version.size
      ) {
        fail("conflict", "Tệp đã thay đổi sau lần đọc của bạn.", {
          path,
          current_version: existing.version,
        });
      }
    } else if (expected_version.sha256 !== "") {
      fail("not_found", "Không tìm thấy tệp.", { path });
    }
    const before = existing?.content;
    const version = versionOf(content, host.store.now());
    map.set(path, {
      path,
      content,
      version,
      encoding: existing?.encoding ?? "utf8",
      eol: existing?.eol ?? "lf",
      has_bom: existing?.has_bom ?? false,
      secret: false,
      ignored: existing?.ignored ?? false,
    });
    const change_id = host.store.id("chg");
    host.store.fileWrites.push({
      change_id,
      workspace_id,
      path,
      ...(before !== undefined && { before }),
      after: content,
      created_ms: host.store.now(),
    });
    host.bus.publish(`workspace:${workspace_id}`, {
      type: "files.changed",
      data: { paths: [path], source: "user", external: false },
    });
    return { change_id, version };
  },
  "file.search": (params, { host }) => {
    if (!params.query) invalid("query", "Chuỗi tìm kiếm không được để trống.");
    if (params.max_results < 1) invalid("max_results", "max_results phải lớn hơn 0.");
    const caseSensitive = params.case_sensitive === true;
    let matches: (line: string) => boolean;
    if (params.regex === true) {
      let expression: RegExp;
      try {
        expression = new RegExp(params.query, caseSensitive ? "" : "i");
      } catch {
        invalid("query", "Biểu thức chính quy không hợp lệ.");
      }
      matches = (line) => expression.test(line);
    } else if (caseSensitive) {
      matches = (line) => line.includes(params.query);
    } else {
      const needle = params.query.toLowerCase();
      matches = (line) => line.toLowerCase().includes(needle);
    }
    const glob = params.glob ? globToRegExp(params.glob.replaceAll("\\", "/")) : undefined;
    const map = stateOf(host.store).files.get(params.workspace_id) ?? new Map<string, FileRecord>();
    const found: { path: string; line: number; preview: string }[] = [];
    let truncated = false;
    search: for (const record of [...map.values()].sort((a, b) => a.path.localeCompare(b.path, "en"))) {
      if (record.secret) continue;
      if (glob && !glob.test(record.path)) continue;
      const lines = record.content.split("\n");
      for (let at = 0; at < lines.length; at++) {
        const text = lines[at] as string;
        if (!matches(text)) continue;
        if (found.length >= params.max_results) {
          truncated = true;
          break search;
        }
        found.push({ path: record.path, line: at + 1, preview: text.trim().slice(0, 200) });
      }
    }
    return { items: found, truncated };
  },
  "file.find": (params, { host }) => {
    if (!params.query) invalid("query", "Chuỗi tìm kiếm không được để trống.");
    const needle = params.query.toLowerCase();
    const limit = pageSize(params.limit);
    const map = stateOf(host.store).files.get(params.workspace_id) ?? new Map<string, FileRecord>();
    const nameOf = (path: string) => path.slice(path.lastIndexOf("/") + 1);
    const rank = (path: string) => (nameOf(path).toLowerCase().includes(needle) ? 0 : 1);
    const items = [...map.values()]
      .filter((record) => !record.ignored)
      .map((record) => record.path)
      .filter((path) => path.toLowerCase().includes(needle))
      .sort((a, b) => rank(a) - rank(b) || a.localeCompare(b, "en"))
      .slice(0, limit)
      .map((path) => ({ path }));
    return { items };
  },
  "file.preview.open": ({ workspace_id, path: rawPath }, { host }) => {
    const path = cleanPath(rawPath);
    const record = find(host.store, workspace_id, path);
    if (record.secret) {
      fail("secret_file", "Tệp có thể chứa bí mật nên không mở xem trước được.", { path });
    }
    // Bản giả lập không mở cổng nào: địa chỉ chỉ có dạng loopback một vé như host thật.
    const ticket = host.store.id("tkt");
    const url = `http://127.0.0.1:47831/preview/${ticket}/${encodeURIComponent(workspace_id)}/${path
      .split("/")
      .map(encodeURIComponent)
      .join("/")}`;
    return { url, expires_ms: host.store.now() + 120_000 };
  },
} satisfies Handlers;
