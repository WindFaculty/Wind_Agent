//! The machine package that comes with the app, in the folder `vm` beside the
//! program. Machines go on when the app closes, so they never run from there:
//! the next version could not replace its files. The first start copies the
//! package to the data folder, one folder per content.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use sha2::{Digest, Sha256};

use crate::error::{VmError, VmResult};

/// Beside the program; the installer puts it there.
const FOLDER: &str = "vm";
/// Lists every file of a package with its digest.
const LIST: &str = "SHA256SUMS";
/// Names of the copies in `<data_root>/runtime/`.
const PREFIX: &str = "app-";

#[derive(Debug, Clone)]
pub struct ShippedPackage {
    folder: PathBuf,
    list: String,
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl ShippedPackage {
    #[must_use]
    pub fn open(folder: PathBuf) -> Option<Self> {
        let list = std::fs::read_to_string(folder.join(LIST)).ok()?;
        Some(Self { folder, list })
    }

    /// The one of this program. Builds for development have none.
    #[must_use]
    pub fn of_this_program() -> Option<&'static Self> {
        static FOUND: OnceLock<Option<ShippedPackage>> = OnceLock::new();
        FOUND
            .get_or_init(|| Self::open(std::env::current_exe().ok()?.parent()?.join(FOLDER)))
            .as_ref()
    }

    /// The one of this program, if `runtime` is where its copy belongs.
    #[must_use]
    pub fn behind(data_root: &Path, runtime: &Path) -> Option<&'static Self> {
        Self::of_this_program().filter(|package| package.home(data_root) == runtime)
    }

    /// The file as installed, readable before there is a copy.
    #[must_use]
    pub fn file(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Where its copy belongs. Another content is another folder.
    #[must_use]
    pub fn home(&self, data_root: &Path) -> PathBuf {
        let id = hex(&Sha256::digest(self.list.as_bytes()));
        data_root
            .join("runtime")
            .join(format!("{PREFIX}{}", &id[..16]))
    }

    /// Does nothing when there is a copy. A folder with the final name is
    /// complete: it gets the name last.
    pub fn copy_to(&self, home: &Path) -> VmResult<()> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        if home.join(LIST).is_file() {
            return Ok(());
        }
        let runtime = home
            .parent()
            .ok_or_else(|| VmError::invalid("thư mục gói máy ảo không có thư mục cha"))?;
        let name = home.file_name().unwrap_or_default().to_string_lossy();
        let partial = runtime.join(format!(".{name}-{}", std::process::id()));
        // Left by a process that had the same number.
        let _ = std::fs::remove_dir_all(&partial);
        let copied = self.copy_files(&partial).and_then(|()| {
            std::fs::rename(&partial, home).or_else(|error| {
                // Another process was faster.
                if home.join(LIST).is_file() {
                    Ok(())
                } else {
                    Err(error.into())
                }
            })
        });
        let _ = std::fs::remove_dir_all(&partial);
        copied?;
        remove_others(runtime, home);
        Ok(())
    }

    fn copy_files(&self, to: &Path) -> VmResult<()> {
        for line in self.list.lines().filter(|line| !line.trim().is_empty()) {
            let (digest, name) = line
                .split_once("  ")
                .ok_or_else(|| VmError::invalid(format!("dòng lạ trong {LIST}: {line}")))?;
            let name = Path::new(name);
            if !name
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(VmError::invalid(format!(
                    "đường dẫn lạ trong {LIST}: {}",
                    name.display()
                )));
            }
            let target = to.join(name);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if copy_with_digest(&self.folder.join(name), &target)? != digest {
                return Err(VmError::unavailable(format!(
                    "tệp {} đi kèm ứng dụng bị hỏng; hãy cài lại ứng dụng",
                    name.display()
                )));
            }
        }
        std::fs::write(to.join(LIST), &self.list)?;
        Ok(())
    }
}

fn copy_with_digest(from: &Path, to: &Path) -> VmResult<String> {
    let mut source = std::fs::File::open(from)?;
    let mut target = std::fs::File::create(to)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        target.write_all(&buffer[..read])?;
    }
    target.sync_all()?;
    Ok(hex(&digest.finalize()))
}

/// Copies of earlier versions, unless a machine still runs from one: Windows
/// keeps a running program from being deleted, so that file goes first.
fn remove_others(runtime: &Path, keep: &Path) {
    for entry in std::fs::read_dir(runtime).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path == keep || !name.to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let program = path.join("bin/openvmm.exe");
        if !program.exists() || std::fs::remove_file(&program).is_ok() {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("wa-shipped-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("folder");
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn package(folder: &Path, program: &str) -> ShippedPackage {
        let files = [("bin/openvmm.exe", program), ("guest/vmlinux", "kernel")];
        let mut list = String::new();
        for (name, content) in files {
            let path = folder.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, content).expect("file");
            list += &format!("{}  {name}\n", hex(&Sha256::digest(content)));
        }
        std::fs::write(folder.join(LIST), list).expect("list");
        ShippedPackage::open(folder.to_path_buf()).expect("package")
    }

    #[test]
    fn the_copy_is_complete_and_replaces_the_one_of_an_earlier_version() {
        let dir = Folder::new("copy");
        let data = dir.0.join("data");
        let first = package(&dir.0.join("one"), "first");
        let old = first.home(&data);
        first.copy_to(&old).expect("first copy");
        let by_hand = data.join("runtime/nvx-0.1.0-windows-whp");
        std::fs::create_dir_all(&by_hand).expect("package of the user");

        let second = package(&dir.0.join("two"), "second");
        let new = second.home(&data);
        assert_ne!(old, new);
        second.copy_to(&new).expect("second copy");
        second.copy_to(&new).expect("nothing left to do");

        assert!(new.join(LIST).is_file());
        let program = std::fs::read_to_string(new.join("bin/openvmm.exe")).expect("program");
        assert_eq!(program, "second");
        let mut left: Vec<_> = std::fs::read_dir(data.join("runtime"))
            .expect("runtime")
            .map(|entry| entry.expect("entry").path())
            .collect();
        left.sort();
        assert_eq!(left, [new, by_hand]);
    }

    #[test]
    fn a_damaged_file_leaves_no_copy() {
        let dir = Folder::new("damaged");
        let shipped = package(&dir.0.join("app"), "program");
        std::fs::write(dir.0.join("app/guest/vmlinux"), "other").expect("damage");
        let home = shipped.home(&dir.0.join("data"));
        let error = shipped.copy_to(&home).expect_err("damaged").to_string();
        assert!(error.contains("vmlinux"), "{error}");
        let left = std::fs::read_dir(home.parent().expect("runtime")).expect("runtime");
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_name_cannot_leave_the_folder() {
        let dir = Folder::new("names");
        std::fs::write(dir.0.join(LIST), "00  ../outside\n").expect("list");
        let shipped = ShippedPackage::open(dir.0.clone()).expect("package");
        assert!(shipped.copy_to(&shipped.home(&dir.0.join("data"))).is_err());
        assert!(!dir.0.join("data/runtime/outside").exists());
    }
}
