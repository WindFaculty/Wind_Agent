//! `skill_script`: chạy script đi kèm một skill bundled (FW4). Chỉ chạy được
//! tệp có trong bảng nhúng, không qua shell, trên cùng đường thực thi (sandbox,
//! Job Object, audit, luật deny) với `run_command`. Đường dẫn script nhận vào bị
//! chính script giới hạn trong workspace (`--root`).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy::{Action, CanonicalPath, PathFacts, Shell};
use windagent_protocol::v3::ToolKind;

use crate::exec::{RunSpec, SandboxSpec};
use crate::tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};
use crate::tools::exec_tool::{run_and_report, windows_shell_mode};

pub const SKILL_SCRIPT_TOOL_NAME: &str = "skill_script";

/// Bảng script được phép: (skill, tên tệp, nội dung, chương trình ngoài cần có).
const SCRIPTS: &[(&str, &str, &str, &[&str])] = &[
    (
        "document-editing",
        "doc.py",
        include_str!("../bundled/document-editing/scripts/doc.py"),
        &[],
    ),
    (
        "video-editing",
        "render.py",
        include_str!("../bundled/video-editing/scripts/render.py"),
        &["ffmpeg", "ffprobe"],
    ),
];

/// Tham số do tool đặt; model không được truyền.
const RESERVED_FLAGS: &[&str] = &["--root"];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SkillScriptParams {
    /// Skill that ships the script, e.g. `document-editing`.
    skill: String,
    /// Script file name, e.g. `doc.py`.
    script: String,
    /// Arguments, one item each. No shell quoting. Paths must be inside the workspace.
    #[serde(default)]
    args: Vec<String>,
    /// Timeout in seconds (1 to 1800); defaults to 600.
    #[serde(default)]
    timeout_s: Option<u64>,
}

type Script = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

fn parse(args: Value) -> Result<(SkillScriptParams, &'static Script), String> {
    let params: SkillScriptParams =
        serde_json::from_value(args).map_err(|error| format!("Tham số không hợp lệ: {error}"))?;
    let script = SCRIPTS
        .iter()
        .find(|(skill, name, ..)| *skill == params.skill && *name == params.script)
        .ok_or_else(|| {
            let known: Vec<String> = SCRIPTS
                .iter()
                .map(|(skill, name, ..)| format!("{skill}/{name}"))
                .collect();
            format!("Không có script này. Chỉ có: {}", known.join(", "))
        })?;
    if let Some(arg) = params.args.iter().find(|arg| {
        RESERVED_FLAGS
            .iter()
            .any(|flag| arg.to_ascii_lowercase().starts_with(flag))
    }) {
        return Err(format!("Không được truyền {arg}: tool tự đặt tham số này."));
    }
    Ok((params, script))
}

/// Ghi script từ binary ra thư mục của WindAgent; nội dung khác bản nhúng (bị
/// sửa, bản cũ) thì ghi lại.
fn extract(profile_root: &Path, script: &Script) -> std::io::Result<PathBuf> {
    let (skill, name, source, _) = script;
    let directory = profile_root.join("skill-runtime").join(skill);
    std::fs::create_dir_all(&directory)?;
    let path = directory.join(name);
    if std::fs::read(&path).ok().as_deref() != Some(source.as_bytes()) {
        let staged = directory.join(format!("{name}.{}.tmp", std::process::id()));
        std::fs::write(&staged, source)?;
        std::fs::rename(&staged, &path)?;
    }
    Ok(path)
}

/// Tìm chương trình theo PATH thành đường dẫn tuyệt đối. Bỏ mục PATH tương đối
/// và mọi thứ nằm trong workspace, để tệp do người khác đặt vào đó không được
/// chạy.
fn find_program(name: &str, workspace: &Path, path_var: &std::ffi::OsStr) -> Option<PathBuf> {
    let workspace = std::fs::canonicalize(workspace).ok()?;
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(path_var)
        // WindowsApps chứa stub mở Store, không phải Python thật.
        .filter(|directory| {
            directory.is_absolute() && !directory.to_string_lossy().contains("WindowsApps")
        })
        .map(|directory| directory.join(&file))
        .find(|candidate| {
            std::fs::canonicalize(candidate)
                .is_ok_and(|real| real.is_file() && !real.starts_with(&workspace))
        })
}

fn quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_alphanumeric() || "._-/\\:=,".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "''"))
    }
}

/// Lệnh đem cho luật deny, chế độ duyệt và audit: đúng tham số được chạy.
/// Chương trình và tệp script (nằm ngoài workspace) ghi bằng tên; được phép chỉ
/// vì script là bản nhúng ghi lại từ binary ngay trước khi chạy. Tiền tố
/// `skill_script:` để người đọc không tưởng đó là tệp trong workspace. Đường
/// dẫn đầy đủ nằm trong `argv` của bản ghi audit.
fn command_line(skill: &str, script: &str, rest: &[String]) -> String {
    ["python", "-I", "-B", "-X", "utf8"]
        .into_iter()
        .map(str::to_string)
        .chain([format!("{SKILL_SCRIPT_TOOL_NAME}:{skill}/{script}")])
        .chain(rest.iter().map(|arg| quote(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn script_args(root: &Path, params: &SkillScriptParams) -> Vec<String> {
    let mut rest = vec!["--root".to_string(), root.to_string_lossy().into_owned()];
    rest.extend(params.args.iter().cloned());
    rest
}

/// Đường dẫn tuyệt đối, đi ngược bằng `..` hoặc trỏ tới tệp có thật phải nằm
/// trong workspace; từ chối trước khi hỏi duyệt. Script kiểm lại mọi đường dẫn,
/// kể cả đường dẫn nằm trong tệp ops và timeline.
fn refuse_outside(ctx: &ToolContext, args: &[String]) -> Result<(), String> {
    let root = ctx.workspace.display_root();
    for arg in args {
        let path = Path::new(arg);
        let climbs = path
            .components()
            .any(|part| part == std::path::Component::ParentDir);
        if (path.has_root() || climbs || root.join(path).exists())
            && matches!(
                windagent_workspace::paths::resolve(&ctx.workspace, arg, None),
                Err(windagent_workspace::PathError::OutsideWorkspace { .. })
            )
        {
            return Err(format!("Đường dẫn nằm ngoài workspace: {arg}"));
        }
    }
    Ok(())
}

pub struct SkillScript;

impl Tool for SkillScript {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: OnceLock<ToolManifest> = OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: SKILL_SCRIPT_TOOL_NAME.to_string(),
            description: "Run a script shipped with a skill (activate the skill first for its arguments). Scripts only read and write inside the workspace; the working directory is the workspace root.".to_string(),
            parameters: params_schema::<SkillScriptParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let (params, script) = parse(args.clone())?;
        if ctx.vm.is_some() || ctx.session.is_guest_mode() {
            return Err("skill_script chưa chạy được trong máy ảo.".to_string());
        }
        refuse_outside(ctx, &params.args)?;
        let root = ctx.workspace.display_root();
        Ok(vec![Action::RunCommand {
            command_line: command_line(script.0, script.1, &script_args(root, &params)),
            shell: if cfg!(windows) {
                Shell::Pwsh
            } else {
                Shell::Bash
            },
            cwd: PathFacts {
                inside_workspace: true,
                is_secret: false,
                is_protected: false,
            },
            workspace_root: CanonicalPath::new(&root.to_string_lossy()),
            secret_dirs: ctx.secret_dirs(),
            network: false,
            checked_read: false,
        }])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let (params, script) = match parse(args) {
                Ok(parsed) => parsed,
                Err(error) => return ToolOutcome::error(error),
            };
            if ctx.vm.is_some() || ctx.session.is_guest_mode() {
                return ToolOutcome::error("skill_script chưa chạy được trong máy ảo.");
            }
            if let Err(error) = refuse_outside(ctx, &params.args) {
                return ToolOutcome::error(error);
            }
            let root = ctx.workspace.display_root().to_path_buf();
            let path_var = std::env::var_os("PATH").unwrap_or_default();
            let find = |name: &str| {
                find_program(name, &root, &path_var).ok_or_else(|| {
                    format!("Không tìm thấy {name} trên máy. Không tự cài: hãy báo người dùng.")
                })
            };
            let python = match find("python").or_else(|error| find("python3").map_err(|_| error)) {
                Ok(path) => path,
                Err(error) => return ToolOutcome::error(error),
            };
            let mut extra_env = ctx.session.command_env();
            // Chỉ giá trị do tool đặt mới được tới script.
            extra_env.retain(|(name, _)| !name.to_ascii_uppercase().starts_with("WA_SKILL_"));
            for name in script.3 {
                match find(name) {
                    Ok(path) => extra_env.push((
                        format!("WA_SKILL_{}", name.to_ascii_uppercase()),
                        path.to_string_lossy().into_owned(),
                    )),
                    Err(error) => return ToolOutcome::error(error),
                }
            }
            let script_path = match extract(ctx.workspace.profile().root(), script) {
                Ok(path) => path,
                Err(error) => {
                    return ToolOutcome::error(format!("Không ghi được script của skill: {error}"));
                }
            };
            let rest = script_args(&root, &params);
            let shown = command_line(script.0, script.1, &rest);
            let mut argv: Vec<String> = ["-I", "-B", "-X", "utf8"].map(str::to_string).to_vec();
            argv.push(script_path.to_string_lossy().into_owned());
            argv.extend(rest);

            let mut spec = RunSpec::new(shown.clone(), Shell::Pwsh, root.clone());
            spec.direct = Some((python, argv));
            spec.extra_env = extra_env;
            spec.sandbox = Some(SandboxSpec {
                profile_root: ctx.workspace.profile().root().to_path_buf(),
                workspace_root: root.clone(),
                mode: windows_shell_mode(ctx, &shown, Shell::Pwsh, false),
                network: false,
                fail_restricted_for_test: false,
            });
            spec.timeout = Duration::from_secs(params.timeout_s.unwrap_or(600).clamp(1, 1800));
            run_and_report(ctx, spec, shown, root.to_string_lossy().into_owned()).await
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_embedded_scripts_and_no_reserved_flags() {
        let ok =
            json!({"skill": "document-editing", "script": "doc.py", "args": ["inspect", "a.docx"]});
        assert!(parse(ok).is_ok());
        for bad in [
            json!({"skill": "document-editing", "script": "test_doc.py"}),
            json!({"skill": "document-editing", "script": "../doc.py"}),
            json!({"skill": "video-editing", "script": "doc.py"}),
            json!({"skill": "document-editing", "script": "doc.py", "args": ["--root", "C:\\"]}),
            json!({"skill": "document-editing", "script": "doc.py", "args": ["--ROOT=C:\\"]}),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn declared_command_names_the_tool_and_quotes_every_argument() {
        let args = ["a b.docx".into(), "it's & %X%".into(), "c.json".into()];
        assert_eq!(
            command_line("document-editing", "doc.py", &args),
            "python -I -B -X utf8 skill_script:document-editing/doc.py 'a b.docx' 'it''s & %X%' c.json"
        );
    }

    fn decide(line: String, deny: &[&str]) -> windagent_policy::Decision {
        let root = r"C:\workspace";
        windagent_policy::evaluate(
            &Action::RunCommand {
                command_line: line,
                shell: Shell::Pwsh,
                cwd: PathFacts {
                    inside_workspace: true,
                    is_secret: false,
                    is_protected: false,
                },
                workspace_root: CanonicalPath::new(root),
                secret_dirs: Vec::new(),
                network: false,
                checked_read: false,
            },
            &windagent_policy::Rules {
                deny_command_prefixes: deny.iter().map(|rule| rule.to_string()).collect(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn deny_rules_and_path_checks_apply_to_the_declared_command() {
        use windagent_policy::Decision;
        use windagent_protocol::v3::PermissionCategory;
        let line = |arg: &str| command_line("document-editing", "doc.py", &[arg.to_string()]);
        assert_eq!(decide(line("a.docx"), &[]), Decision::Allow);
        assert!(matches!(
            decide(line("a.docx"), &["python"]),
            Decision::Deny { .. }
        ));
        for (arg, expected) in [
            (r"C:\other\a.docx", PermissionCategory::OutsideWorkspace),
            (".env", PermissionCategory::SecretFile),
        ] {
            assert!(
                matches!(decide(line(arg), &[]), Decision::Ask { category, .. } if category == expected),
                "{arg}"
            );
        }
        // Cách ghi theo tên không phải đặc quyền: `run_command` chạy đúng tệp
        // đó bằng đường dẫn thật vẫn phải hỏi.
        assert!(matches!(
            decide(
                r"python C:\profile\skill-runtime\document-editing\doc.py a.docx".to_string(),
                &[]
            ),
            Decision::Ask { .. }
        ));
    }

    #[test]
    fn extract_restores_a_modified_script() {
        let profile = tempfile::tempdir().expect("tempdir");
        let path = extract(profile.path(), &SCRIPTS[0]).expect("extract");
        std::fs::write(&path, "tampered").expect("tamper");
        extract(profile.path(), &SCRIPTS[0]).expect("extract again");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), SCRIPTS[0].2);
    }

    #[test]
    fn programs_inside_the_workspace_are_never_picked() {
        let workspace = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("tempdir");
        let file = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        std::fs::write(workspace.path().join(file), "").expect("plant");
        let only_workspace =
            std::env::join_paths([workspace.path(), Path::new(".")]).expect("join");
        assert_eq!(
            find_program("ffmpeg", workspace.path(), &only_workspace),
            None
        );
        std::fs::write(outside.path().join(file), "").expect("real");
        let both = std::env::join_paths([workspace.path(), outside.path()]).expect("join");
        assert_eq!(
            find_program("ffmpeg", workspace.path(), &both),
            Some(outside.path().join(file))
        );
    }
}
