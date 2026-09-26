# CLI Contract v1 (P22)

Trạng thái: **frozen tại P22** (CLI product contract). Nguồn ngữ nghĩa lỗi:
[errors.md](errors.md) §4. Command runtime backend: [commands.md](commands.md).
Kiểm chứng tự động: `cargo test -p wind-cli --test p22_cli_contract`.

Phase này chỉ khóa bề mặt sản phẩm CLI; không thay Agent Core. Các phase sau
(P23–P33) hiện thực hóa contract này (packaging, first-run, interactive UX,
approval UX, doctor/error/logging, performance, release gate).

## 1. Bề mặt lệnh (frozen)

| Invocation | Ngữ nghĩa | Output |
|---|---|---|
| `wind` | Mở phiên interactive trong workspace hiện tại; delegate đúng một code path với `wind chat` | human |
| `wind chat [--session ID]` | Phiên chat interactive tường minh | human |
| `wind run "..."` | One-shot: chạy prompt rồi exit | human |
| `wind doctor` | Cổng kiểm tra deployment (read-only) | human |
| `wind --version`, `wind --help` | Thông tin binary | human |
| `wind --json <command>` | Machine mode: JSON trên stdout cho benchmark/CI/automation | json |

Toàn bộ cây lệnh hiện có theo thứ tự enum `Command` (`apps/cli/src/lib.rs:69-225`):
`doctor`, `setup`, `auth`, `config`, `schema`, `session`, `artifact`, `backup`,
`chat`, `run`, `cancel`, `models`, `providers`, `usage`, `router`, `control`,
`tools`, `approvals`, `approve`, `task`, `deps`, `debug` (kèm subcommand
`providers check`, `auth set|status|remove`). Giữ nguyên tên; contract này chỉ
khóa entry point ở root và các quy tắc output/exit code bên dưới.

### Root không có positional argument

`wind "fix bug"` là usage error (exit `2`), cố ý:

- positional ở root xung đột với Clap subcommand;
- MVP chỉ dùng `wind` (interactive) và `wind run "..."` (one-shot);
- shorthand `wind "..."` chỉ được cân nhắc sau khi contract ổn định.

### Cờ toàn cục

Bốn cờ sau là global; đặt trước hoặc sau subcommand đều hợp lệ
(`apps/cli/src/lib.rs:44-66`): `--json`, `--debug`, `--workspace <DIR>`,
`--profile <NAME>`. `--workspace` luôn override auto-detection.

`--debug` (P30) bật log mức DEBUG trên stderr và đổi cách render lỗi: nối thêm
chuỗi `caused by:` đã redact. Trong machine mode nó thay đổi *nội dung* output
JSON, nên `wind --debug --json …` không deterministic như `wind --json …`.

## 2. Quy tắc bất biến

1. stdout: progress + kết quả; stderr: warning + error. Không trộn.
2. `--json`: chỉ JSON trên stdout; không banner, không prompt người dùng.
3. `wind` (không subcommand) và `wind chat` **dùng chung entry point và runtime,
   nhưng KHÔNG cùng engine thực thi**. `run()` truyền cờ
   `coding_interactive = cli.command.is_none()` (`apps/cli/src/lib.rs:443,560`) xuống
   `commands::chat::chat(args, session, coding)`, và cờ đó chọn giữa hai nhánh
   (`apps/cli/src/commands/chat.rs:590-614`):
   - `wind` (interactive) → `runtime.agents.coding_task(...)` + `TaskConsumer` — chạy
     coding loop có tool.
   - `wind chat` → `runtime.agents.chat(...)` + `CliConsumer` — vòng hỏi đáp model
     không tool.

   `wind --json` không subcommand cũng đi nhánh `coding` nhưng ở machine mode (không
   banner; mỗi dòng stdin là một turn) — dùng cho automation.
4. `wind --help`, `wind --version`, `wind --json doctor` phải deterministic:
   cùng input + cùng môi trường → cùng output, cùng exit code.
5. CLI là thin client: build command, stream canonical event, render kết quả;
   không business logic, không storage/provider/credential access.
6. Không in secret/credential trong bất kỳ output nào (invariant 65/66).

## 3. Exit codes (frozen)

| Code | Hằng số | Ngữ nghĩa |
|---|---|---|
| 0 | `exit::OK` | Thành công (kể cả duplicate idempotent) |
| 2 | `exit::INVALID` | Usage/contract sai, config invalid, `INVALID_COMMAND`, not found |
| 10 | `exit::POLICY_DENIED` | `POLICY_DENIED` / `APPROVAL_DENIED` |
| 11 | `exit::APPROVAL_PENDING` | Approval chờ xử lý / `APPROVAL_EXPIRED` |
| 12 | `exit::CANCELLED` | Turn/session bị cancel |
| 13 | `exit::VERIFICATION_FAILED` | Verification fail |
| 14 | `exit::CONFLICT` | `INVALID_TRANSITION`, `TURN_ALREADY_ACTIVE`, `VERSION_CONFLICT`, idempotency mismatch |
| 20 | `exit::WORKSPACE_ERROR` | Lỗi workspace/`PATH_OUTSIDE_WORKSPACE` |
| 70 | `exit::INTERNAL` | Lỗi còn lại (có correlation_id trong log) |

Bảng này khớp [errors.md](errors.md) §4 và không đổi số trong P22–P33; các phase
error UX chỉ được cải thiện **rendering**, không đổi mapping. Clap trả exit `2`
cho usage error (unknown subcommand, positional root, thiếu tham số).

## 4. Acceptance

```text
wind --help            exit 0, deterministic, không cần config
wind --version         exit 0, deterministic, chứa version + protocol/schema
wind --json doctor     exit 0 với config hợp lệ; JSON parse được, deterministic
wind                   mở interactive (stdin đóng/`/exit` → exit 0, không usage error)
wind "fix bug"         exit 2 (root positional bị từ chối)
wind teleport          exit 2 (unknown subcommand)
```

Nếu `wind doctor` báo READY thì `wind` phải khởi động được (invariant P11/P30).
