//! File store for the automatic-model routing config (`model.auto.get/set`).
//!
//! The config lives in `<profile>/auto_routing.json` with a revision counter;
//! saves check `expected_revision` and validate the rules first.

use std::fs;
use std::path::{Path, PathBuf};

use windagent_disk::ProfileRoot;
use windagent_model_routing::{Config as AutoRoutingConfig, validate as validate_auto_routing};

pub const AUTO_ROUTING_FILE: &str = "auto_routing.json";

#[derive(Debug, PartialEq, Eq)]
pub enum AutoRoutingError {
    /// `expected_revision` does not match the stored revision.
    Conflict {
        current_revision: u64,
    },
    /// The config failed validation; each pair is `(field, reason)`.
    Invalid(Vec<(String, String)>),
    Io(String),
}

impl AutoRoutingError {
    /// Vietnamese message ready for an API error.
    #[must_use]
    pub fn message_vi(&self) -> String {
        match self {
            Self::Conflict { current_revision } => format!(
                "Cấu hình auto model đã thay đổi (revision hiện tại: {current_revision}). Mở lại rồi thử tiếp."
            ),
            Self::Invalid(problems) => problems
                .iter()
                .map(|(field, reason)| format!("{field}: {reason}"))
                .collect::<Vec<_>>()
                .join("; "),
            Self::Io(error) => format!("Không lưu được cấu hình auto model: {error}"),
        }
    }
}

/// Path of the auto-model routing config inside a profile.
#[must_use]
pub fn auto_routing_path(root: &ProfileRoot) -> PathBuf {
    root.root().join(AUTO_ROUTING_FILE)
}

/// Reads the saved config. A missing or corrupt file reads as `None`.
#[must_use]
pub fn load_auto_routing(path: &Path) -> Option<AutoRoutingConfig> {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<AutoRoutingConfig>(&raw).ok())
}

/// Serialises read-compare-write: two windows saving at the same time with the
/// same `expected_revision` must not both succeed.
static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Validates `next`, checks `expected_revision` against the stored revision,
/// bumps the revision and writes the file.
pub fn save_auto_routing(
    path: &Path,
    expected_revision: Option<u64>,
    mut next: AutoRoutingConfig,
) -> Result<AutoRoutingConfig, AutoRoutingError> {
    let _guard = SAVE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = load_auto_routing(path).unwrap_or_default();
    if let Some(expected) = expected_revision
        && expected != current.revision
    {
        return Err(AutoRoutingError::Conflict {
            current_revision: current.revision,
        });
    }
    if let Err(problems) = validate_auto_routing(&next) {
        return Err(AutoRoutingError::Invalid(
            problems
                .into_iter()
                .map(|problem| (problem.field, problem.message.to_string()))
                .collect(),
        ));
    }
    next.revision = current.revision.saturating_add(1);
    let encoded = serde_json::to_string_pretty(&next)
        .map_err(|error| AutoRoutingError::Io(error.to_string()))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| AutoRoutingError::Io(error.to_string()))?;
    }
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, encoded).map_err(|error| AutoRoutingError::Io(error.to_string()))?;
    fs::rename(&temp, path).map_err(|error| AutoRoutingError::Io(error.to_string()))?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_model_routing::{
        Condition as AutoRoutingCondition, Mode as AutoRoutingMode, ModelRef,
        Rule as AutoRoutingRule,
    };

    fn model(provider: &str, id: &str) -> ModelRef {
        ModelRef::new(provider, id)
    }

    fn tiers_config() -> AutoRoutingConfig {
        AutoRoutingConfig {
            enabled: true,
            mode: AutoRoutingMode::Tiers,
            tiers: windagent_model_routing::Tiers {
                standard: vec![model("p", "m")],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn saving_bumps_the_revision_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(AUTO_ROUTING_FILE);
        assert!(load_auto_routing(&path).is_none());

        let first = save_auto_routing(&path, None, tiers_config()).unwrap();
        assert_eq!(first.revision, 1);
        let second = save_auto_routing(&path, Some(1), tiers_config()).unwrap();
        assert_eq!(second.revision, 2);

        let reloaded = load_auto_routing(&path).unwrap();
        assert_eq!(reloaded, second);
        assert_eq!(reloaded.tiers.standard.len(), 1);
    }

    #[test]
    fn stale_expected_revision_conflicts_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(AUTO_ROUTING_FILE);
        save_auto_routing(&path, None, tiers_config()).unwrap();
        let err = save_auto_routing(&path, Some(0), tiers_config()).unwrap_err();
        assert_eq!(
            err,
            AutoRoutingError::Conflict {
                current_revision: 1
            }
        );
        assert_eq!(load_auto_routing(&path).unwrap().revision, 1);
    }

    #[test]
    fn invalid_rules_are_rejected_with_their_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(AUTO_ROUTING_FILE);
        let mut config = tiers_config();
        config.rules.push(AutoRoutingRule {
            enabled: true,
            when: AutoRoutingCondition::Contains {
                text: "  ".to_string(),
            },
            model_ref: model("p", "m"),
        });
        let err = save_auto_routing(&path, None, config).unwrap_err();
        let AutoRoutingError::Invalid(problems) = err else {
            panic!("expected invalid, got different error");
        };
        assert_eq!(problems[0].0, "rules[0].when.text");
        assert!(load_auto_routing(&path).is_none());
    }

    #[test]
    fn a_corrupt_file_reads_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(AUTO_ROUTING_FILE);
        fs::write(&path, "not json").unwrap();
        assert!(load_auto_routing(&path).is_none());
        let saved = save_auto_routing(&path, Some(0), tiers_config()).unwrap();
        assert_eq!(saved.revision, 1);
    }

    #[test]
    fn two_saves_from_the_same_revision_let_exactly_one_through() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(AUTO_ROUTING_FILE);
        save_auto_routing(&path, None, tiers_config()).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let outcomes: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let path = path.clone();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        save_auto_routing(&path, Some(1), tiers_config())
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        let succeeded = outcomes.iter().filter(|outcome| outcome.is_ok()).count();
        let conflicts = outcomes
            .iter()
            .filter(|outcome| {
                matches!(
                    outcome,
                    Err(AutoRoutingError::Conflict {
                        current_revision: 2
                    })
                )
            })
            .count();
        assert_eq!((succeeded, conflicts), (1, 1), "{outcomes:?}");
        assert_eq!(load_auto_routing(&path).unwrap().revision, 2);
    }
}
