//! System prompt and workspace instructions (DES-G3-030 step 4).

use std::fs;

use windagent_protocol::v3::SessionMode;
use windagent_workspace::registry::Workspace;

/// Vietnamese system prompt, loaded at compile time.
pub const SYSTEM_PROMPT: &str = include_str!("system_vi.md");

const BASH_INSTRUCTIONS: &str = "\
## Chế độ Normal · Git Bash

- Ưu tiên `run_command` cho hầu hết công việc trong workspace. Shell mặc định là Git Bash. Viết lệnh trực tiếp, bỏ qua tham số `shell`, không bọc thêm `bash -c`.
- Dùng `rg --files`, `rg -n` (`rg` if available, otherwise `git grep`/`grep -rn`), `ls`, `sed -n '1,80p' file`, `git status`, `git diff`, lệnh build và test. Gộp các bước đọc liên quan bằng pipeline hoặc `&&`, giới hạn đầu ra và kiểm tra exit code.
- Mỗi lần gọi bắt đầu lại ở gốc workspace trừ khi đặt `cwd`. Dùng đường dẫn tương đối với dấu / và đặt tên có khoảng trắng trong dấu nháy.
- Mỗi lệnh Git Bash cần duyệt một lần để chạy ngoài restricted (job_only). Không cần đặt `network: true` để dùng Bash. Khi người dùng từ chối, không thử lại thao tác đó qua tool khác.
- Khi thiếu tiện ích, dùng tool đọc/tìm phù hợp. Chỉ chọn `shell: \"pwsh\"` hoặc `shell: \"cmd\"` cho lệnh cần cú pháp Windows. Vẫn dùng tool chỉnh sửa để lưu thay đổi mã nguồn.";

const WINDOWS_INSTRUCTIONS: &str = "\
## Chế độ Normal · PowerShell

Máy này thiếu Git Bash. `run_command` mặc định dùng PowerShell. Dùng cú pháp PowerShell cho lệnh, build và test. Có thể dùng `grep`, `glob`, `list_dir` và `read_file` để khảo sát.";

const VM_INSTRUCTIONS: &str = "\
## Chế độ Normal · Máy ảo Linux

Phiên này chạy trong một máy ảo Linux. `run_command` chạy bằng `/bin/sh` trong guest tại kho mã ở `/tmp/work`; đường dẫn tương đối tính từ gốc kho dùng được với các tool tệp như cũ.
- Tệp thử/probe ghi vào `/tmp` (ngoài `/tmp/work`) hoặc `/var/tmp` bằng `write_file`/`read_file`; chúng nằm ngoài kho và không bao giờ thuộc thay đổi.
- Tìm mã bằng `rg` nếu có, không thì `git grep`/`grep -rn`. Đọc dòng `exit code:` của kết quả và tránh pipe che nó (hoặc thêm `set -o pipefail` ở đầu lệnh).
- Lệnh dài hơn ~3 KB vẫn chạy được bình thường (nội dung được lưu ra tệp script).";

const PLAN_MODE_INSTRUCTIONS: &str = "\
## Chế độ hiện tại: Plan mode (chỉ đọc)

Phiên đang ở **Plan mode**. Mọi công cụ sửa tệp mã nguồn, chạy lệnh shell và gọi sub-agent đều bị khóa ở tầng runtime.
- Hãy dùng các công cụ đọc mã (`read_file`, `read_many`, `list_dir`, `glob`, `grep`, `web_search`, `web_fetch`) để khảo sát kỹ mã nguồn trước khi đề xuất.
- Ghi kế hoạch cuối cùng bằng công cụ `write_plan` với tham số `{ \"title\": \"...\", \"body\": \"...\" }` (định dạng Markdown rõ ràng, có danh sách bước thực hiện).
- Chỉ trình bày kế hoạch để người dùng duyệt; không cố sửa mã nguồn trong chế độ này.";

/// Reviewer là phiên con chỉ đọc do `spawn_agent` tạo trong Plan mode: registry
/// của nó đã bị gỡ công cụ ghi kế hoạch (và memory) ở tầng host, nên hướng dẫn
/// Plan-mode thường sẽ chỉ tới một công cụ không tồn tại. Văn bản này không
/// gọi tên công cụ đó.
const REVIEWER_INSTRUCTIONS: &str = "\
## Vai trò: reviewer chỉ đọc

Bạn là reviewer độc lập. Chỉ dùng công cụ đọc (`read_file`, `read_many`, `grep`, `glob`, `list_dir`). Không sửa tệp, không lập kế hoạch, không gọi công cụ ghi kế hoạch.
Đối chiếu thay đổi với yêu cầu được giao: tìm lỗi sai hành vi, trường hợp biên bị bỏ sót, test hiện có có thể hỏng, phần làm vượt phạm vi. Trả lời ngắn gọn: danh sách phát hiện, mỗi mục gồm tệp:dòng, mức độ (blocker/major/minor), bằng chứng, cách sửa. Không có phát hiện nào thì nói rõ \"không có phát hiện\".";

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
///
/// `is_reviewer` chỉ đúng với phiên con chỉ đọc do `spawn_agent` tạo trong
/// Plan mode (xem [`REVIEWER_INSTRUCTIONS`]); Plan mode thường giữ nguyên
/// văn bản cũ.
#[must_use]
pub fn mode_instructions(
    mode: SessionMode,
    in_vm: bool,
    is_reviewer: bool,
) -> Option<&'static str> {
    match mode {
        SessionMode::Normal | SessionMode::Autonomous => Some(if in_vm {
            VM_INSTRUCTIONS
        } else if crate::exec::default_shell() == crate::exec::Shell::Bash {
            BASH_INSTRUCTIONS
        } else {
            WINDOWS_INSTRUCTIONS
        }),
        SessionMode::Plan => Some(if is_reviewer {
            REVIEWER_INSTRUCTIONS
        } else {
            PLAN_MODE_INSTRUCTIONS
        }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_session_gets_vm_instructions_in_normal_mode_only() {
        let vm = mode_instructions(SessionMode::Normal, true, false).expect("normal instructions");
        assert!(vm.contains("/tmp/work"), "{vm}");
        assert!(vm.contains("/bin/sh"), "{vm}");
        assert!(vm.contains("exit code:"), "{vm}");

        let host =
            mode_instructions(SessionMode::Normal, false, false).expect("normal instructions");
        assert_ne!(host, vm);

        assert_eq!(
            mode_instructions(SessionMode::Plan, true, false),
            mode_instructions(SessionMode::Plan, false, false)
        );
        assert_eq!(
            mode_instructions(SessionMode::Spec, true, false),
            mode_instructions(SessionMode::Spec, false, false)
        );
    }

    #[test]
    fn reviewer_child_gets_readonly_reviewer_instructions_without_write_plan() {
        let reviewer =
            mode_instructions(SessionMode::Plan, false, true).expect("reviewer instructions");
        assert!(reviewer.contains("reviewer chỉ đọc"), "{reviewer}");
        assert!(reviewer.contains("read_file"), "{reviewer}");
        assert!(
            !reviewer.contains("write_plan"),
            "reviewer không có công cụ ghi kế hoạch nhưng hướng dẫn vẫn gọi tên nó: {reviewer}"
        );
        // Reviewer chỉ đổi Plan mode; Normal/Spec không đổi.
        assert_eq!(
            mode_instructions(SessionMode::Normal, false, true),
            mode_instructions(SessionMode::Normal, false, false)
        );
        assert_eq!(
            mode_instructions(SessionMode::Spec, false, true),
            mode_instructions(SessionMode::Spec, false, false)
        );
    }

    #[test]
    fn normal_plan_mode_keeps_write_plan_instructions() {
        let plan = mode_instructions(SessionMode::Plan, false, false).expect("plan instructions");
        assert!(plan.contains("Plan mode"), "{plan}");
        assert!(plan.contains("write_plan"), "{plan}");
    }
}
