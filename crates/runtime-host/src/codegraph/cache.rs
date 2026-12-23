//! What a type check proved, what of it still holds, and its copy on disk.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use windagent_codegraph::semantic::{SemanticFile, SemanticIndex, Target};

const FILE_NAME: &str = "semantic.json";
const VERSION: u32 = 2;

/// `(line, column, definition)`.
type StoredTarget = (u32, u32, Option<(String, u32)>);

/// A finished type check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TypeCheck {
    pub index: SemanticIndex,
    /// Hash of every Rust file when the check started.
    pub hashes: HashMap<String, String>,
}

impl TypeCheck {
    /// The part that still holds for the files as they are now, by path to
    /// hash. A target in a changed file may have moved to another line, so it
    /// is left to syntax instead of being called external.
    pub(super) fn usable(&self, current: &HashMap<&str, &str>) -> SemanticIndex {
        let unchanged = |path: &str, hash: &str| current.get(path) == Some(&hash);
        let files = self
            .index
            .files
            .iter()
            .filter(|(path, file)| unchanged(path, &file.content_hash))
            .map(|(path, file)| {
                let targets = file
                    .targets
                    .iter()
                    .filter(|(_, target)| {
                        target.as_ref().is_none_or(|target| {
                            self.hashes
                                .get(&target.path)
                                .is_some_and(|hash| unchanged(&target.path, hash))
                        })
                    })
                    .map(|(position, target)| (*position, target.clone()))
                    .collect();
                let file = SemanticFile {
                    content_hash: file.content_hash.clone(),
                    targets,
                };
                (path.clone(), file)
            })
            .collect();
        SemanticIndex { files }
    }

    /// Whether the file is new or not what it was when the check started. A
    /// file the check never covered (another platform, outside the Cargo
    /// workspace) has not moved: checking again would not cover it either.
    pub(super) fn moved(&self, path: &str, hash: &str) -> bool {
        self.hashes.get(path).is_none_or(|known| known != hash)
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    hashes: HashMap<String, String>,
    files: Vec<StoredFile>,
}

#[derive(Serialize, Deserialize)]
struct StoredFile {
    path: String,
    hash: String,
    targets: Vec<StoredTarget>,
}

pub(super) fn save(directory: &Path, check: &TypeCheck) -> std::io::Result<()> {
    let stored = Stored {
        version: VERSION,
        hashes: check.hashes.clone(),
        files: check
            .index
            .files
            .iter()
            .map(|(path, file)| StoredFile {
                path: path.clone(),
                hash: file.content_hash.clone(),
                targets: file
                    .targets
                    .iter()
                    .map(|(&(line, column), target)| {
                        let target = target.as_ref().map(|t| (t.path.clone(), t.line));
                        (line, column, target)
                    })
                    .collect(),
            })
            .collect(),
    };
    std::fs::create_dir_all(directory)?;
    let temporary = directory.join(format!("{FILE_NAME}.tmp"));
    std::fs::write(&temporary, serde_json::to_vec(&stored)?)?;
    std::fs::rename(temporary, directory.join(FILE_NAME))
}

/// `None` when there is no cache or it cannot be used.
pub(super) fn load(directory: &Path) -> Option<TypeCheck> {
    let bytes = std::fs::read(directory.join(FILE_NAME)).ok()?;
    let stored: Stored = serde_json::from_slice(&bytes).ok()?;
    if stored.version != VERSION {
        return None;
    }
    let files = stored.files.into_iter().map(|file| {
        let targets = file
            .targets
            .into_iter()
            .map(|(line, column, target)| {
                let target = target.map(|(path, line)| Target { path, line });
                ((line, column), target)
            })
            .collect();
        let content = SemanticFile {
            content_hash: file.hash,
            targets,
        };
        (file.path, content)
    });
    Some(TypeCheck {
        index: SemanticIndex {
            files: files.collect(),
        },
        hashes: stored.hashes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(path: &str) -> Option<Target> {
        Some(Target {
            path: path.into(),
            line: 2,
        })
    }

    /// `b.rs` calls into `a.rs`, `c.rs` and a dependency.
    fn check() -> TypeCheck {
        let file = SemanticFile {
            content_hash: "b1".into(),
            targets: [
                ((3, 7), target("a.rs")),
                ((4, 1), None),
                ((5, 1), target("c.rs")),
            ]
            .into(),
        };
        TypeCheck {
            index: SemanticIndex {
                files: [("b.rs".to_string(), file)].into(),
            },
            hashes: [("a.rs", "a1"), ("b.rs", "b1"), ("c.rs", "c1")]
                .map(|(path, hash)| (path.to_string(), hash.to_string()))
                .into(),
        }
    }

    #[test]
    fn a_file_changed_during_the_check_is_not_trusted() {
        let current = [("a.rs", "a1"), ("b.rs", "b2"), ("c.rs", "c1")].into();
        assert!(check().usable(&current).files.is_empty());
    }

    #[test]
    fn a_target_in_a_changed_file_falls_back_to_syntax() {
        let current = [("a.rs", "a2"), ("b.rs", "b1"), ("c.rs", "c1")].into();
        let usable = check().usable(&current);
        let targets = &usable.files["b.rs"].targets;
        assert!(
            !targets.contains_key(&(3, 7)),
            "stale line must not be used"
        );
        assert_eq!(targets[&(4, 1)], None);
        assert_eq!(targets[&(5, 1)], target("c.rs"));
    }

    #[test]
    fn only_a_changed_or_new_file_has_moved() {
        let check = check();
        assert!(!check.moved("b.rs", "b1"));
        assert!(!check.moved("a.rs", "a1"), "never covered, but unchanged");
        assert!(check.moved("a.rs", "a2"));
        assert!(check.moved("new.rs", "n1"));
    }

    #[test]
    fn saved_results_load_back_and_damage_is_ignored() {
        let directory = tempfile::tempdir().expect("tempdir");
        let check = check();
        save(directory.path(), &check).expect("save");
        save(directory.path(), &check).expect("save over the previous one");
        assert_eq!(load(directory.path()), Some(check));

        std::fs::write(directory.path().join(FILE_NAME), b"{").expect("damage");
        assert_eq!(load(directory.path()), None);
    }
}
