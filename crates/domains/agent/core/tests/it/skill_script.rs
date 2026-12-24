//! `skill_script` và đường chạy argv trực tiếp. Cần Python trên PATH.
#![cfg(windows)]

use windagent_agent_testkit as common;

use std::sync::Arc;
use windagent_toolset::BuiltinTools as _;

use common::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::tool::ToolRegistry;
use windagent_exec::{RunSpec, Shell, run_command};
use windagent_session_api::ContentBlock;
use windagent_toolset::worker_kind::WorkerKind;

fn python() -> std::path::PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .filter(|directory| !directory.to_string_lossy().contains("WindowsApps"))
        .map(|directory| directory.join("python.exe"))
        .find(|path| path.is_file())
        .expect("python.exe on PATH")
}

#[tokio::test]
async fn direct_arguments_reach_the_program_unchanged() {
    let folder = tempfile::tempdir().expect("tempdir");
    let args = [
        "a b",
        "it's \"x\"",
        "a&echo injected",
        "%PATH%",
        "$HOME",
        "c:\\d e\\",
    ];
    let mut argv = vec![
        "-I".to_string(),
        "-c".to_string(),
        "import json,sys; print(json.dumps(sys.argv[1:]))".to_string(),
    ];
    argv.extend(args.map(str::to_string));
    let mut spec = RunSpec::new("shown only", Shell::Pwsh, folder.path());
    spec.direct = Some((python(), argv));
    let result = run_command(spec, None, CancellationToken::new(), |_| {})
        .await
        .expect("run");
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    let seen: Vec<String> = serde_json::from_str(result.head.trim()).expect("json");
    assert_eq!(seen, args);
}

#[tokio::test]
async fn batch_files_are_never_run_directly() {
    let folder = tempfile::tempdir().expect("tempdir");
    for name in ["x.bat", "x.cmd", "x.BAT", "x"] {
        let program = folder.path().join(name);
        std::fs::write(&program, "@echo off\r\n").expect("write");
        let mut spec = RunSpec::new("shown only", Shell::Pwsh, folder.path());
        spec.direct = Some((program, vec!["a&b".to_string()]));
        let error = run_command(spec, None, CancellationToken::new(), |_| {})
            .await
            .expect_err(name);
        assert!(error.to_string().contains("tệp thực thi"), "{error}");
    }
}

#[tokio::test]
async fn skill_script_runs_in_the_workspace_and_stays_there() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let mut registry = ToolRegistry::m1();
    WorkerKind::Docs.apply(&mut registry);
    session.set_tools(registry).expect("tools");

    let inspect = |file: &str| {
        (
            "skill_script",
            json!({"skill": "document-editing", "script": "doc.py", "args": ["inspect", file]}),
        )
    };
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        inspect("a & %PATH%.docx"),
        inspect("../outside.docx"),
    ]));
    gateway.push(text_reply("Đã xong."));
    let gateway = Arc::new(gateway);
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "xem tệp".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, gateway.clone())
        .await
        .expect("run turn");

    let seen = request_text(gateway.requests().last().expect("second request"));
    // Script chạy và nhận nguyên tên tệp có `&` và `%`.
    assert!(seen.contains("a & %PATH%.docx"), "{seen}");
    assert!(seen.contains("FileNotFoundError"), "{seen}");
    assert!(seen.contains("ngoài workspace: ../outside.docx"), "{seen}");
    assert!(
        fixture
            .workspace
            .profile()
            .root()
            .join("skill-runtime/document-editing/doc.py")
            .is_file()
    );
}

/// Sửa docx và dựng video thật qua tool: sandbox mặc định phải cho Python,
/// tệp tạm và ffmpeg ghi được trong workspace.
#[tokio::test]
#[ignore = "cần ffmpeg trên PATH"]
async fn edit_and_render_write_their_outputs() {
    let fixture = fixture(&[("README.md", "demo\n")]);
    let root = fixture.workspace.root().to_path_buf();
    let made = std::process::Command::new(python())
        .current_dir(&root)
        .args(["-I", "-c", MAKE_SAMPLES])
        .status()
        .expect("python");
    assert!(made.success(), "cần ffmpeg trên PATH");
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let mut registry = ToolRegistry::m1();
    WorkerKind::Docs.apply(&mut registry);
    session.set_tools(registry).expect("tools");
    // Giá trị có sẵn trong phiên không được thay ffmpeg mà tool chọn.
    session.set_command_env(vec![(
        "WA_SKILL_FFMPEG".to_string(),
        "C:\\khong\\co\\ffmpeg.exe".to_string(),
    )]);

    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "skill_script",
            json!({"skill": "document-editing", "script": "doc.py",
                   "args": ["edit", "a.docx", "ops.json", "b.docx"]}),
        ),
        (
            "skill_script",
            json!({"skill": "video-editing", "script": "render.py",
                   "args": ["t.json", "out.mp4"]}),
        ),
    ]));
    gateway.push(text_reply("Đã xong."));
    let gateway = Arc::new(gateway);
    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "sửa và dựng".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    session
        .run_turn(&turn, gateway.clone())
        .await
        .expect("run turn");

    let seen = request_text(gateway.requests().last().expect("second request"));
    assert!(root.join("b.docx").is_file(), "{seen}");
    assert!(root.join("out.mp4").is_file(), "{seen}");
    assert!(seen.contains("sandbox: restricted"), "{seen}");
}

const MAKE_SAMPLES: &str = r#"
import json, subprocess, zipfile
W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
with zipfile.ZipFile("a.docx", "w") as z:
    z.writestr("word/document.xml", f'<w:document xmlns:w="{W}"><w:body><w:p><w:r><w:t>cu</w:t></w:r></w:p></w:body></w:document>')
json.dump([{"op": "replace_text", "paragraph": 0, "find": "cu", "replace": "moi"}], open("ops.json", "w"))
subprocess.run(["ffmpeg", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc=size=128x96:rate=10:duration=1", "-pix_fmt", "yuv420p", "a.mp4"], check=True)
json.dump({"width": 128, "height": 96, "fps": 10, "clips": [{"src": "a.mp4"}], "subtitles": [{"start": 0, "end": 1, "text": "chào"}]}, open("t.json", "w"))
"#;
