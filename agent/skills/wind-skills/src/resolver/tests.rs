//! Resolver tests: what a resolution accepts, and how it explains a rejection.

use super::*;
use crate::manifest::tests::base_manifest;
use crate::manifest::{SkillDependency, ToolRequirement};

fn env() -> ResolverEnvironment {
    let mut env = ResolverEnvironment::new("1.0.0");
    env.tools
        .insert(AvailableTool::new("repo.read", 1, "hash-read"));
    env
}

#[test]
fn a_simple_set_resolves_deterministically() {
    let mut leaf = base_manifest("leaf");
    leaf.description = "leaf".to_string();
    let mut root = base_manifest("root");
    root.dependencies = vec![SkillDependency {
        id: "leaf".to_string(),
        version: "1.0.0".to_string(),
        hash: None,
    }];
    let first = resolve(&[leaf.clone(), root.clone()], &["root"], &env()).unwrap();
    let second = resolve(&[root, leaf], &["root"], &env()).unwrap();
    assert_eq!(first.digest(), second.digest());
    assert_eq!(first.order(), &["leaf".to_string(), "root".to_string()]);
    assert!(first.contains("leaf"));
}

#[test]
fn a_cycle_reports_the_dependency_path() {
    let mut a = base_manifest("a");
    a.dependencies = vec![SkillDependency {
        id: "b".to_string(),
        version: "1.0.0".to_string(),
        hash: None,
    }];
    let mut b = base_manifest("b");
    b.dependencies = vec![SkillDependency {
        id: "a".to_string(),
        version: "1.0.0".to_string(),
        hash: None,
    }];
    let error = resolve(&[a, b], &["a"], &env()).unwrap_err();
    match error {
        SkillError::DependencyCycle { path } => {
            assert_eq!(
                path,
                vec!["a".to_string(), "b".to_string(), "a".to_string()]
            );
        }
        other => panic!("expected a cycle, got {other:?}"),
    }
}

#[test]
fn a_missing_tool_reports_the_dependency_path() {
    let mut root = base_manifest("root");
    root.required_tools = vec![ToolRequirement::new("editor.mutate", 1)];
    let error = resolve(&[root], &["root"], &env()).unwrap_err();
    match error {
        SkillError::MissingTool { tool, path, .. } => {
            assert_eq!(tool, "editor.mutate");
            assert_eq!(path, vec!["root".to_string()]);
        }
        other => panic!("expected a missing tool, got {other:?}"),
    }
}

#[test]
fn a_tool_hash_mismatch_is_reported() {
    let mut root = base_manifest("root");
    root.required_tools = vec![ToolRequirement {
        name: "repo.read".to_string(),
        min_version: 1,
        hash: Some("deadbeef".to_string()),
        exclusive: false,
    }];
    assert!(matches!(
        resolve(&[root], &["root"], &env()),
        Err(SkillError::HashMismatch { .. })
    ));
}

#[test]
fn an_incompatible_dependency_version_is_reported() {
    let mut leaf = base_manifest("leaf");
    leaf.version = "1.0.0".to_string();
    let mut root = base_manifest("root");
    root.dependencies = vec![SkillDependency {
        id: "leaf".to_string(),
        version: "2.0.0".to_string(),
        hash: None,
    }];
    assert!(matches!(
        resolve(&[leaf, root], &["root"], &env()),
        Err(SkillError::IncompatibleVersion { .. })
    ));
}

#[test]
fn an_exclusive_tool_conflict_is_reported() {
    let mut a = base_manifest("a");
    a.required_tools = vec![ToolRequirement::new("editor.mutate", 1).exclusive()];
    let mut b = base_manifest("b");
    b.required_tools = vec![ToolRequirement::new("editor.mutate", 1).exclusive()];
    let mut toolenv = env();
    toolenv
        .tools
        .insert(AvailableTool::new("editor.mutate", 1, "h"));
    let error = resolve(&[a, b], &["a", "b"], &toolenv).unwrap_err();
    assert!(matches!(error, SkillError::Conflict { .. }));
}

#[test]
fn the_set_digest_does_not_depend_on_the_order_the_roots_were_declared() {
    let a = base_manifest("a");
    let b = base_manifest("b");
    let first = resolve(&[a.clone(), b.clone()], &["a", "b"], &env()).unwrap();
    let second = resolve(&[a, b], &["b", "a"], &env()).unwrap();
    assert_eq!(
        first.digest(),
        second.digest(),
        "the same skill set produced two digests"
    );
}

#[test]
fn a_missing_root_is_reported_as_not_found() {
    let error = resolve(&[], &["ghost"], &env()).unwrap_err();
    match error {
        SkillError::NotFound(id) => assert_eq!(id, "ghost"),
        other => panic!("a missing skill was reported as {other:?}"),
    }
}

#[test]
fn a_missing_dependency_is_reported_as_a_missing_skill_with_its_path() {
    let mut root = base_manifest("root");
    root.dependencies = vec![SkillDependency {
        id: "ghost".to_string(),
        version: "1.0.0".to_string(),
        hash: None,
    }];
    let error = resolve(&[root], &["root"], &env()).unwrap_err();
    match error {
        SkillError::MissingSkill {
            skill,
            dependency,
            path,
        } => {
            assert_eq!(skill, "root");
            assert_eq!(dependency, "ghost");
            assert_eq!(path, vec!["root".to_string()]);
        }
        other => panic!("expected a missing skill, got {other:?}"),
    }
}

#[test]
fn a_nested_missing_dependency_carries_the_whole_path() {
    let mut mid = base_manifest("mid");
    mid.dependencies = vec![SkillDependency {
        id: "ghost".to_string(),
        version: "1.0.0".to_string(),
        hash: None,
    }];
    let mut root = base_manifest("root");
    root.dependencies = vec![SkillDependency {
        id: "mid".to_string(),
        version: "1.0.0".to_string(),
        hash: None,
    }];
    let error = resolve(&[mid, root], &["root"], &env()).unwrap_err();
    match error {
        SkillError::MissingSkill { skill, path, .. } => {
            assert_eq!(skill, "mid");
            assert_eq!(path, vec!["root".to_string(), "mid".to_string()]);
        }
        other => panic!("expected a missing skill, got {other:?}"),
    }
}

#[test]
fn a_missing_tool_is_still_reported_as_a_missing_tool() {
    // The new variant must not swallow the case it was added next to.
    let mut root = base_manifest("root");
    root.required_tools = vec![ToolRequirement::new("editor.mutate", 1)];
    let error = resolve(&[root], &["root"], &env()).unwrap_err();
    assert!(matches!(
        error,
        SkillError::MissingTool { ref tool, .. } if tool == "editor.mutate"
    ));
}

#[test]
fn an_unsupported_app_version_is_reported() {
    let mut root = base_manifest("root");
    root.supported_app_versions = vec!["2.0.0".to_string()];
    assert!(matches!(
        resolve(&[root], &["root"], &env()),
        Err(SkillError::UnsupportedAppVersion { .. })
    ));
}
