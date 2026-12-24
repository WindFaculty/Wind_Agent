use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use windagent_code_api::{LspArtifact, LspCatalogEntry, LspLanguage};
use windagent_platform::supervisor::{
    ManagedEnv, ProcessKey, ProcessSupervisor, ShortLivedSpec, ShortLivedStatus,
};

use crate::host::WorkspaceRef;

pub(super) fn language_name(language: LspLanguage) -> &'static str {
    match language {
        LspLanguage::Typescript => "typescript",
        LspLanguage::Python => "python",
        LspLanguage::Rust => "rust",
    }
}

pub(super) fn server_id(language: LspLanguage) -> &'static str {
    match language {
        LspLanguage::Typescript => "typescript-language-server",
        LspLanguage::Python => "pyright",
        LspLanguage::Rust => "rust-analyzer",
    }
}

#[derive(Clone)]
pub(super) struct Launch {
    pub program: PathBuf,
    pub path: PathBuf,
    pub args: Vec<String>,
    pub version: Option<String>,
    pub artifacts: Vec<LspArtifact>,
    pub tsserver: Option<PathBuf>,
}

impl Launch {
    fn executable(path: PathBuf, args: Vec<String>) -> Self {
        Self {
            program: path.clone(),
            path,
            args,
            version: None,
            artifacts: Vec::new(),
            tsserver: None,
        }
    }

    fn node(node: PathBuf, entry: PathBuf) -> Self {
        let args = vec![entry.to_string_lossy().into_owned(), "--stdio".into()];
        Self {
            path: entry,
            ..Self::executable(node, args)
        }
    }
}

pub(super) fn executable_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions =
        std::env::var_os("PATHEXT").unwrap_or_else(|| OsString::from(".EXE;.CMD;.BAT"));
    find_executable(name, &path, &extensions)
}

fn find_executable(name: &str, path: &OsStr, extensions: &OsStr) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(windows) {
        // npm also writes an extensionless POSIX shim beside each .cmd.
        // It cannot be passed to CreateProcessW as a Windows executable.
        candidates.extend(
            extensions
                .to_string_lossy()
                .split(';')
                .filter(|ext| {
                    [".exe", ".cmd", ".bat", ".com"]
                        .iter()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                })
                .map(|ext| format!("{name}{ext}")),
        );
    } else {
        candidates.push(name.to_string());
    }
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| {
            candidates
                .iter()
                .map(|name| dir.join(name))
                .find(|file| file.is_file())
        })
}

fn entry_path(language: LspLanguage) -> &'static str {
    match language {
        LspLanguage::Typescript => "lib/cli.mjs",
        LspLanguage::Python => "langserver.index.js",
        LspLanguage::Rust => unreachable!(),
    }
}

pub(super) fn installed_entry(root: &Path, language: LspLanguage) -> PathBuf {
    root.join("node_modules")
        .join(server_id(language))
        .join(entry_path(language))
}

pub(super) fn installed_root(profile: &Path, entry: &LspCatalogEntry) -> PathBuf {
    profile
        .join("lsp")
        .join(&entry.server_id)
        .join(version(entry))
}

pub(super) fn version(entry: &LspCatalogEntry) -> &str {
    entry
        .artifacts
        .iter()
        .find(|artifact| artifact.name == entry.server_id)
        .map_or("", |artifact| &artifact.version)
}

pub(super) fn artifacts(entry: &LspCatalogEntry) -> Vec<LspArtifact> {
    entry
        .artifacts
        .iter()
        .map(|a| LspArtifact {
            name: a.name.clone(),
            version: a.version.clone(),
            sha256: a.sha256.clone(),
        })
        .collect()
}

pub(super) fn installed_launch(
    profile: &Path,
    entry: &LspCatalogEntry,
) -> Result<Option<Launch>, String> {
    let root = installed_root(profile, entry);
    let path = installed_entry(&root, entry.language);
    if !path.is_file() || !super::install::verified_install(&root, entry) {
        return Ok(None);
    }
    let node = executable_on_path("node").ok_or("Node.js is required on PATH for LSP")?;
    let mut launch = Launch::node(node, path);
    launch.artifacts = artifacts(entry);
    launch.version = Some(version(entry).into());
    if entry.language == LspLanguage::Typescript {
        launch.tsserver = Some(root.join("node_modules/typescript/lib/tsserver.js"));
    }
    Ok(Some(launch))
}

pub(super) async fn path_launch(
    language: LspLanguage,
    workspace: Option<&WorkspaceRef>,
    supervisor: &ProcessSupervisor,
) -> Result<Option<Launch>, String> {
    if language == LspLanguage::Rust {
        return rust_on_path(workspace, supervisor).await;
    }
    let name = if language == LspLanguage::Python {
        "pyright-langserver"
    } else {
        server_id(language)
    };
    let Some(path) = executable_on_path(name) else {
        return Ok(None);
    };
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        if let Some(entry) = path.parent().and_then(|dir| {
            std::iter::once(dir.join("node_modules"))
                .chain(dir.parent().map(Path::to_path_buf))
                .map(|dir| dir.join(server_id(language)).join(entry_path(language)))
                .find(|entry| entry.is_file())
        }) {
            let node = executable_on_path("node").ok_or("Node.js is required on PATH for LSP")?;
            return Ok(Some(Launch::node(node, entry)));
        }
        if executable_on_path("node").is_none() {
            return Err("Node.js is required on PATH for LSP".into());
        }
    }
    Ok(Some(Launch::executable(path, vec!["--stdio".into()])))
}

#[cfg(all(test, windows))]
#[test]
fn windows_path_selects_npm_cmd_shim_over_posix_shim() {
    let dir = tempfile::tempdir().unwrap();
    let name = "typescript-language-server";
    std::fs::write(dir.path().join(name), "#!/bin/sh").unwrap();
    let cmd = dir.path().join(format!("{name}.cmd"));
    std::fs::write(&cmd, "@echo fixture").unwrap();
    let path = std::env::join_paths([dir.path()]).unwrap();
    let selected = find_executable(name, &path, OsStr::new(".EXE;.CMD")).unwrap();
    assert!(
        selected
            .to_string_lossy()
            .eq_ignore_ascii_case(&cmd.to_string_lossy())
    );
}

async fn rust_on_path(
    workspace: Option<&WorkspaceRef>,
    supervisor: &ProcessSupervisor,
) -> Result<Option<Launch>, String> {
    let direct = executable_on_path("rust-analyzer");
    let rustup = executable_on_path("rustup");
    // The rustup proxy on PATH exists even when the component is absent.
    if let Some(path) = &direct
        && rustup
            .as_ref()
            .is_none_or(|rustup| rustup.parent() != path.parent())
    {
        return Ok(Some(Launch::executable(path.clone(), Vec::new())));
    }
    let Some(rustup) = rustup else {
        return Ok(None);
    };
    let key = ProcessKey::Lsp {
        workspace_id: workspace.map_or("", |w| w.id.as_str()).into(),
        language: format!("rust-discovery-{}", uuid::Uuid::new_v4()),
    };
    let mut spec = ShortLivedSpec::lsp_probe(
        key,
        rustup.to_string_lossy(),
        vec!["which".into(), "rust-analyzer".into()],
        Duration::from_secs(2),
    )
    .with_env(ManagedEnv::new().plain("RUSTUP_AUTO_INSTALL", "0"));
    if let Some(workspace) = workspace {
        spec = spec.with_cwd(workspace.display_root.clone());
    }
    let output = supervisor
        .run_short_lived(spec)
        .await
        .map_err(|e| e.to_string())?;
    if output.status != (ShortLivedStatus::Exited { code: 0 }) {
        return Ok(None);
    }
    let path = PathBuf::from(output.stdout.trim());
    Ok((path.is_absolute() && path.is_file()).then(|| Launch::executable(path, Vec::new())))
}
