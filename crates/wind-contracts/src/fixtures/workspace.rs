//! Temporary workspace fixture (G01-08 §20.5). Every test gets an isolated
//! root; the developer repository is never mutated.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct TempWorkspace {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl TempWorkspace {
    /// An empty isolated workspace root.
    pub fn empty() -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("windagent-workspace-")
            .tempdir()?;
        let root = dir.path().to_path_buf();
        Ok(Self { _dir: dir, root })
    }

    /// Copy of `fixtures/repo-mini` (off-by-one fixture), isolated per test.
    pub fn from_repo_mini() -> io::Result<Self> {
        let workspace = Self::empty()?;
        let source = super::fixtures_root().join("repo-mini");
        copy_dir_recursive(&source, workspace.root())?;
        Ok(workspace)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.root.join(relative)
    }

    pub fn write(&self, relative: impl AsRef<Path>, content: &str) -> io::Result<()> {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)
    }

    pub fn read(&self, relative: impl AsRef<Path>) -> io::Result<String> {
        fs::read_to_string(self.path(relative))
    }

    /// A protected runtime root inside the workspace (`.wind`).
    pub fn runtime_root(&self) -> PathBuf {
        self.root.join(".wind")
    }
}

fn copy_dir_recursive(source: &Path, destination: &Path) -> io::Result<()> {
    if !source.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("fixture directory not found: {}", source.display()),
        ));
    }
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            // Skip caches that must never be part of a fixture copy.
            let name = entry.file_name();
            if name == "__pycache__" || name == ".pytest_cache" {
                continue;
            }
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}
