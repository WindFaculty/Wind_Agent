//! System prompt and workspace instructions (DES-G3-030 step 4).

use std::fs;

use windagent_protocol::v3::SessionMode;
use windagent_workspace::registry::Workspace;

/// Vietnamese system prompt, loaded at compile time.
pub const SYSTEM_PROMPT: &str = include_str!("system_vi.md");

const PLAN_MODE_INSTRUCTIONS: &str = "\
## Chế độ hiện tại: Plan mode (chỉ đọc)

Phiên đang ở **Plan mode**. Mọi công cụ sửa tệp mã nguồn, chạy lệnh shell và gọi sub-agent đều bị khóa ở tầng runtime.
- Hãy dùng các công cụ đọc mã (`read_file`, `read_many`, `list_dir`, `glob`, `grep`, `web_search`, `web_fetch`) để khảo sát kỹ mã nguồn trước khi đề xuất.
- Ghi kế hoạch cuối cùng bằng công cụ `write_plan` với tham số `{ \"title\": \"...\", \"body\": \"...\" }` (định dạng Markdown rõ ràng, có danh sách bước thực hiện).
- Chỉ trình bày kế hoạch để người dùng duyệt; không cố sửa mã nguồn trong chế độ này.";

const SPEC_MODE_INSTRUCTIONS: &str = "\
## Chế độ hiện tại: Spec mode (chỉ đọc)

Phiên đang ở **Spec mode**. Mọi công cụ sửa tệp mã nguồn, chạy lệnh shell và gọi sub-agent đều bị khóa ở tầng runtime.
- Hãy dùng các công cụ đọc mã để khảo sát kỹ trước khi viết đặc tả.
- Ghi bộ đặc tả ba tệp bằng công cụ `write_plan` với tham số `{ \"kind\": \"spec\", \"spec_id\": \"...\", \"file\": \"requirements\"|\"design\"|\"tasks\", \"content\": \"...\" }`:
  1. Bắt đầu bằng `requirements` (bỏ trống `spec_id` ở lần ghi đầu để host tự tạo slug).
  2. Tiếp theo ghi `design` với cùng `spec_id`.
  3. Cuối cùng ghi `tasks` theo định dạng danh sách đánh dấu `- [ ] T1 Tiêu đề` và hậu tố `(depends: T1, T2)` khi có phụ thuộc; thụt lề 2 khoảng trắng cho task con.";

/// Mode-specific system prompt instructions injected into the `mode_instructions`
/// segment of [`crate::context::build_system_extra`] (DES-G5-201).
#[must_use]
pub fn mode_instructions(mode: SessionMode) -> Option<&'static str> {
    match mode {
        SessionMode::Normal => None,
        SessionMode::Plan => Some(PLAN_MODE_INSTRUCTIONS),
        SessionMode::Spec => Some(SPEC_MODE_INSTRUCTIONS),
    }
}

/// Workspace instructions larger than this are truncated (DES-G3-030).
pub const MAX_INSTRUCTIONS_BYTES: usize = 32 * 1024;

const INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// Reads the first existing instruction file at the workspace root.
///
/// `AGENTS.md` wins over `CLAUDE.md`; the file is truncated on a UTF-8 boundary
/// at [`MAX_INSTRUCTIONS_BYTES`].
#[must_use]
pub fn workspace_instructions(workspace: &Workspace) -> Option<String> {
    for name in INSTRUCTION_FILES {
        let path = workspace.root().join(name);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let mut end = bytes.len().min(MAX_INSTRUCTIONS_BYTES);
        while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
            end -= 1;
        }
        return Some(String::from_utf8_lossy(&bytes[..end]).into_owned());
    }
    None
}

/// Composes the model system prompt: base rules plus workspace instructions.
#[must_use]
pub fn compose_system(workspace: &Workspace) -> String {
    let mut system = String::with_capacity(SYSTEM_PROMPT.len() + 1024);
    system.push_str(SYSTEM_PROMPT);
    if let Some(instructions) = workspace_instructions(workspace) {
        system.push_str("\n\n## Hướng dẫn riêng của workspace\n\n");
        system.push_str(&instructions);
    }
    system
}
