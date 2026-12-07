#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use windagent_store::paths::ProfileRoot;
use windagent_workspace::{
    ReadResult, ResolvedPath, TextRead, Workspace, WorkspaceRegistry, read_text, resolve,
};

pub struct Fixture {
    pub dir: TempDir,
    pub profile: ProfileRoot,
    pub registry: WorkspaceRegistry,
    pub workspace: Arc<Workspace>,
}

pub fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("ws");
    fs::create_dir_all(&root).expect("workspace root");
    let profile = ProfileRoot::new(dir.path().join("profile"));
    fixture_at(dir, root, profile, None)
}

pub fn fixture_with_audit(profile: ProfileRoot, audit: Arc<windagent_store::AuditLog>) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("ws");
    fs::create_dir_all(&root).expect("workspace root");
    fixture_at(dir, root, profile, Some(audit))
}

fn fixture_at(
    dir: TempDir,
    root: PathBuf,
    profile: ProfileRoot,
    audit: Option<Arc<windagent_store::AuditLog>>,
) -> Fixture {
    let registry = match audit {
        Some(audit) => WorkspaceRegistry::with_audit(profile.clone(), audit),
        None => WorkspaceRegistry::new(profile.clone()),
    };
    let workspace = registry.open(&root).expect("open workspace");
    Fixture {
        dir,
        profile,
        registry,
        workspace,
    }
}

impl Fixture {
    pub fn path(&self, relative: &str) -> PathBuf {
        self.workspace
            .root()
            .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR))
    }

    pub fn outside_path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn write(&self, relative: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        fs::write(&path, bytes).expect("write fixture file");
        path
    }

    pub fn read(&self, relative: &str) -> Vec<u8> {
        fs::read(self.path(relative)).expect("read fixture file")
    }

    pub fn text(&self, relative: &str) -> String {
        String::from_utf8(self.read(relative)).expect("utf-8 fixture file")
    }

    pub fn resolve(&self, relative: &str) -> ResolvedPath {
        resolve(&self.workspace, relative, None).expect("resolve")
    }

    pub fn read_text(&self, relative: &str) -> TextRead {
        let path = self.resolve(relative);
        match read_text(&self.workspace, &path).expect("read text") {
            ReadResult::Text(text) => text,
            ReadResult::Binary(binary) => {
                panic!("expected text, got binary of {} bytes", binary.size.get())
            }
        }
    }

    pub fn has_temp_files(&self) -> Vec<PathBuf> {
        let mut temps = Vec::new();
        collect_temps(self.workspace.root(), &mut temps);
        temps
    }
}

fn collect_temps(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_temps(&path, out);
        } else if path
            .file_name()
            .map(|name| name.to_string_lossy().contains(".wa-tmp-"))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
}
