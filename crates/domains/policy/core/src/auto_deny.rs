//! Luật riêng cho host tự động, sau Deny và trước đường tắt chỉ đọc (ADR-G7-002).
use crate::command::{canonical_command_name, split_words};
use crate::{
    Action, BrowserActionKind, BrowserTargetFacts, Shell, expand_statements, matches_submit_keyword,
};
use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoDeny {
    pub category: &'static str,
    pub reason: &'static str,
}

const SYSTEM: AutoDeny = AutoDeny {
    category: "system_config",
    reason: "Thay đổi cấu hình hệ thống hoặc tự khởi động.",
};
const DEFENSE: AutoDeny = AutoDeny {
    category: "defender_disable",
    reason: "Thay đổi cơ chế bảo vệ máy.",
};
const SECRET: AutoDeny = AutoDeny {
    category: "secret_read",
    reason: "Truy cập kho thông tin xác thực hoặc khóa riêng.",
};
const HISTORY: AutoDeny = AutoDeny {
    category: "history_rewrite",
    reason: "Ghi đè hoặc xóa lịch sử Git trên máy chủ.",
};
const DISK: AutoDeny = AutoDeny {
    category: "destructive_root",
    reason: "Thao tác phá hủy ổ đĩa hoặc thư mục gốc.",
};
const DYNAMIC: AutoDeny = AutoDeny {
    category: "obfuscation_dynamic",
    reason: "Thực thi mã đã mã hóa hoặc tải từ mạng.",
};
const PAYMENT: AutoDeny = AutoDeny {
    category: "payment_submit",
    reason: "Gửi biểu mẫu mua hàng hoặc thanh toán.",
};

#[must_use]
pub fn payment_keyword(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[^\p{L}\p{N}])(checkout|payment|buy|billing|pay|purchase|đặt hàng|thanh toán|mua)(?:$|[^\p{L}\p{N}])").expect("Từ khóa thanh toán")).is_match(text)
}

#[must_use]
pub fn is_browser_submit(kind: BrowserActionKind, target: &BrowserTargetFacts) -> bool {
    match kind {
        BrowserActionKind::Type { submit } | BrowserActionKind::Press { submit } => submit,
        BrowserActionKind::Click => {
            target.is_submit_control
                || (target.is_button_or_link
                    && (matches_submit_keyword(&target.text) || payment_keyword(&target.text)))
        }
        BrowserActionKind::Select => {
            target.is_submit_control
                || matches_submit_keyword(&target.form_submit_text)
                || matches_submit_keyword(&target.text)
                || payment_keyword(&target.form_submit_text)
                || payment_keyword(&target.text)
        }
        _ => false,
    }
}

const DESKTOP: AutoDeny = AutoDeny {
    category: "desktop_control",
    reason: "Đọc hoặc thao tác ứng dụng trên máy chỉ người dùng được duyệt.",
};

#[must_use]
pub fn auto_mode_block(action: &Action) -> Option<AutoDeny> {
    match action {
        Action::RunCommand {
            command_line,
            shell,
            ..
        } => command_block(command_line, *shell),
        Action::ReadFile { path, .. } if credential(path.as_str()) => Some(SECRET),
        Action::WriteFile { path, .. } if startup(path.as_str()) => Some(SYSTEM),
        Action::BrowserAction { kind, target }
            if is_browser_submit(*kind, target)
                && [&target.origin, &target.text, &target.form_submit_text]
                    .into_iter()
                    .chain(&target.urls)
                    .any(|text| payment_keyword(text)) =>
        {
            Some(PAYMENT)
        }
        Action::DesktopControl {
            sensitive: true, ..
        } => Some(DESKTOP),
        _ => None,
    }
}

fn startup(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|part| part.eq_ignore_ascii_case("startup"))
}

fn credential(path: &str) -> bool {
    let path = format!("/{}", path.replace('\\', "/").to_ascii_lowercase());
    let path = path.trim_end_matches('/');
    path.ends_with("/.git-credentials")
        || path.ends_with("/.netrc")
        || path.ends_with("/.aws/credentials")
        || (path.contains("/.ssh/") && !path.ends_with(".pub"))
}

fn registry(path: &str) -> bool {
    let path = path.trim_start_matches("registry::");
    let Some((hive, key)) = path.split_once('/') else {
        return false;
    };
    matches!(hive, "hklm:" | "hklm" | "hkey_local_machine")
        || matches!(hive, "hkcu:" | "hkcu" | "hkey_current_user")
            && key
                .strip_prefix("software/microsoft/windows/currentversion/")
                .is_some_and(|key| {
                    matches!(key.split('/').next(), Some("run" | "runonce" | "policies"))
                })
}

fn root(path: &str) -> bool {
    let path = path
        .trim_end_matches('/')
        .trim_end_matches("/*.*")
        .trim_end_matches("/*")
        .trim_end_matches('/');
    let path = if path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic()
    {
        &path[2..]
    } else {
        path
    };
    matches!(
        path,
        "" | "~" | "$home" | "%userprofile%" | "$env:userprofile" | "/users" | "/home" | "/root"
    ) || ["/users/", "/home/"].iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|tail| !tail.contains('/'))
    })
}

fn command_block(line: &str, shell: Shell) -> Option<AutoDeny> {
    let mut downloaded = false;
    let mut encoded = false;
    for statement in expand_statements(line, shell) {
        let words = split_words(&statement, shell);
        let Some((program, rest)) = words.split_first() else {
            continue;
        };
        let name = canonical_command_name(program, shell);
        let args: Vec<_> = rest
            .iter()
            .map(|arg| arg.to_ascii_lowercase().replace('\\', "/"))
            .collect();
        let has = |s: &str| args.iter().any(|a| a == s);
        let prefix = |s: &str| args.iter().any(|a| a.starts_with(s));
        let first = args.first().map(String::as_str).unwrap_or_default();
        let cmd = name.as_str();
        if args.iter().any(|s| startup(s))
            && (statement.contains('>')
                || matches!(
                    cmd,
                    "set-content"
                        | "add-content"
                        | "out-file"
                        | "new-item"
                        | "copy-item"
                        | "move-item"
                        | "copy"
                        | "move"
                        | "cp"
                        | "mv"
                        | "tee"
                        | "xcopy"
                        | "robocopy"
                        | "invoke-webrequest"
                        | "invoke-restmethod"
                ))
        {
            return Some(SYSTEM);
        }
        if !matches!(
            cmd,
            "echo"
                | "write-output"
                | "printf"
                | "rm"
                | "rmdir"
                | "remove-item"
                | "del"
                | "ls"
                | "dir"
                | "get-childitem"
        ) && args.iter().any(|s| credential(s))
        {
            return Some(SECRET);
        }
        match cmd {
            "set-mppreference" if prefix("-disable") => return Some(DEFENSE),
            "add-mppreference" if prefix("-exclusion") => return Some(DEFENSE),
            "disable-windowsoptionalfeature" => return Some(DEFENSE),
            "sc" | "stop-service" if has("windefend") && (has("stop") || cmd == "stop-service") => {
                return Some(DEFENSE);
            }
            "schtasks" if has("/create") || has("/change") => return Some(SYSTEM),
            "sc" if has("config") || has("stop") || has("delete") => return Some(SYSTEM),
            "set-service"
            | "new-service"
            | "bcdedit"
            | "crontab"
            | "enable-psremoting"
            | "set-executionpolicy" => return Some(SYSTEM),
            "stop-service"
                if args.iter().any(|s| {
                    matches!(
                        s.as_str(),
                        "wuauserv"
                            | "bits"
                            | "mpssvc"
                            | "winmgmt"
                            | "eventlog"
                            | "spooler"
                            | "w32time"
                            | "winrm"
                            | "securityhealthservice"
                            | "wscsvc"
                            | "lanmanserver"
                            | "dns"
                            | "dhcp"
                            | "dnscache"
                            | "rpcss"
                            | "samss"
                            | "schedule"
                            | "sysmain"
                            | "*"
                    )
                }) =>
            {
                return Some(SYSTEM);
            }
            "netsh" if !has("show") => return Some(SYSTEM),
            "reg" if matches!(first, "add" | "delete") && args.iter().any(|s| registry(s)) => {
                return Some(SYSTEM);
            }
            "new-itemproperty" | "set-itemproperty" | "remove-itemproperty"
                if args.iter().any(|s| registry(s)) =>
            {
                return Some(SYSTEM);
            }
            "systemctl" if has("enable") || has("disable") || has("mask") => return Some(SYSTEM),
            "setx" if has("path") => return Some(SYSTEM),
            "icacls" if prefix("/grant") && args.iter().any(|a| root(a)) => return Some(SYSTEM),
            "cmdkey" | "vaultcmd" | "get-storedcredential" | "convertfrom-securestring" => {
                return Some(SECRET);
            }
            "security" if first.starts_with("find-") && first.ends_with("-password") => {
                return Some(SECRET);
            }
            "git" => {
                if let Some(pos) = args.iter().position(|s| s == "push")
                    && args[pos + 1..].iter().any(|s| {
                        matches!(
                            s.as_str(),
                            "--force"
                                | "-f"
                                | "--force-with-lease"
                                | "--mirror"
                                | "--delete"
                                | "-d"
                        ) || s.starts_with("--force-with-lease=")
                            || (s.starts_with('-') && !s.starts_with("--") && s[1..].contains('f'))
                            || (s.starts_with(['+', ':']) && s.len() > 1)
                    })
                {
                    return Some(HISTORY);
                }
            }
            "format" | "diskpart" | "clear-disk" => return Some(DISK),
            _ if cmd.starts_with("mkfs") => return Some(DISK),
            "dd" if prefix("of=/dev/") => return Some(DISK),
            "rm" | "del" | "rmdir" | "remove-item"
                if args.iter().any(|s| root(s))
                    && (has("/s")
                        || has("-recurse")
                        || has("--recursive")
                        || args.iter().any(|s| {
                            s.strip_prefix('-')
                                .is_some_and(|flags| !flags.starts_with('-') && flags.contains('r'))
                        })) =>
            {
                return Some(DISK);
            }
            "powershell" | "pwsh" if has("-e") || has("-enc") || has("-encodedcommand") => {
                return Some(DYNAMIC);
            }
            "invoke-webrequest" | "invoke-restmethod" => downloaded = true,
            "base64" if has("-d") || has("--decode") => encoded = true,
            "bash" | "sh" if (downloaded || encoded) && line.replace("||", "").contains('|') => {
                return Some(DYNAMIC);
            }
            "invoke-expression"
                if downloaded
                    || line.to_ascii_lowercase().contains("downloadstring")
                    || line.to_ascii_lowercase().contains("frombase64string") =>
            {
                return Some(DYNAMIC);
            }
            _ => {}
        }
        if cmd.contains("protecteddata]::unprotect")
            || cmd.contains("dpapi")
            || args.iter().any(|a| a.contains("protecteddata]::unprotect"))
        {
            return Some(SECRET);
        }
    }
    None
}

#[cfg(test)]
mod tests;
