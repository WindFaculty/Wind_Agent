//! Skill resolver (WA08.P3.T2).
//!
//! The resolver turns a set of manifests into an immutable [`ResolvedSet`]
//! that a task or release pins. Every rejection carries the dependency path so
//! a driver can explain *why* the set does not resolve: a missing tool, an
//! incompatible version, a hash mismatch, a dependency cycle or an
//! exclusive-tool conflict.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::error::SkillError;
use crate::manifest::SkillManifest;

/// One tool the environment offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableTool {
    pub name: String,
    pub version: u32,
    /// Artifact hash the catalog published.
    pub hash: String,
}

impl AvailableTool {
    pub fn new(name: impl Into<String>, version: u32, hash: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version,
            hash: hash.into(),
        }
    }
}

/// Tools available to the resolver.
#[derive(Debug, Clone, Default)]
pub struct ToolCatalog {
    tools: BTreeMap<String, AvailableTool>,
}

impl ToolCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, tool: AvailableTool) {
        self.tools.insert(tool.name.clone(), tool);
    }

    pub fn get(&self, name: &str) -> Option<&AvailableTool> {
        self.tools.get(name)
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

/// A skill already installed in the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledSkill {
    pub id: String,
    pub version: String,
    pub digest: String,
}

/// Everything the resolver needs to know about the running app.
#[derive(Debug, Clone, Default)]
pub struct ResolverEnvironment {
    pub app_version: String,
    pub tools: ToolCatalog,
}

impl ResolverEnvironment {
    pub fn new(app_version: impl Into<String>) -> Self {
        Self {
            app_version: app_version.into(),
            tools: ToolCatalog::new(),
        }
    }
}

/// One pinned skill in a resolved set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPin {
    pub id: String,
    pub version: String,
    pub digest: String,
}

/// An immutable resolved dependency set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSet {
    pins: Vec<SkillPin>,
    order: Vec<String>,
    digest: String,
}

impl ResolvedSet {
    pub fn pins(&self) -> &[SkillPin] {
        &self.pins
    }

    /// Dependency-first resolution order.
    pub fn order(&self) -> &[String] {
        &self.order
    }

    /// Digest of the whole set; the value a release records.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn contains(&self, id: &str) -> bool {
        self.pins.iter().any(|pin| pin.id == id)
    }

    pub fn get(&self, id: &str) -> Option<&SkillPin> {
        self.pins.iter().find(|pin| pin.id == id)
    }
}

/// Resolve `roots` against the manifests in `graph`.
pub fn resolve(
    graph: &[SkillManifest],
    roots: &[&str],
    env: &ResolverEnvironment,
) -> Result<ResolvedSet, SkillError> {
    let mut manifests: BTreeMap<String, &SkillManifest> = BTreeMap::new();
    for manifest in graph {
        if manifests.insert(manifest.id.clone(), manifest).is_some() {
            return Err(SkillError::Conflict {
                first: manifest.id.clone(),
                second: manifest.id.clone(),
                resource: "duplicate manifest id".to_string(),
            });
        }
    }

    let mut order: Vec<String> = Vec::new();
    let mut visiting: Vec<String> = Vec::new();
    let mut visited: Vec<String> = Vec::new();

    for root in roots {
        visit(root, &manifests, &mut visiting, &mut visited, &mut order)?;
    }

    let mut digests: BTreeMap<String, String> = BTreeMap::new();
    let mut pins: Vec<SkillPin> = Vec::new();
    let mut exclusive: BTreeMap<String, String> = BTreeMap::new();

    for id in &order {
        let manifest = manifests
            .get(id)
            .copied()
            .ok_or_else(|| SkillError::NotFound(id.clone()))?;
        manifest.validate()?;

        if !manifest.supports_app(&env.app_version) {
            return Err(SkillError::UnsupportedAppVersion {
                skill: manifest.id.clone(),
                required: manifest.supported_app_versions.join(", "),
                app: env.app_version.clone(),
            });
        }

        for dependency in &manifest.dependencies {
            let dep =
                manifests
                    .get(&dependency.id)
                    .copied()
                    .ok_or_else(|| SkillError::MissingTool {
                        skill: manifest.id.clone(),
                        tool: dependency.id.clone(),
                        path: dependency_path(&manifests, roots, &manifest.id),
                    })?;
            if dep.version != dependency.version {
                return Err(SkillError::IncompatibleVersion {
                    skill: manifest.id.clone(),
                    dependency: dependency.id.clone(),
                    required: dependency.version.clone(),
                    available: dep.version.clone(),
                });
            }
            if let Some(expected) = &dependency.hash {
                let actual = digests.get(&dependency.id).cloned().unwrap_or_default();
                if &actual != expected {
                    return Err(SkillError::HashMismatch {
                        subject: dependency.id.clone(),
                        expected: expected.clone(),
                        actual,
                    });
                }
            }
        }

        for tool in &manifest.required_tools {
            let available = env
                .tools
                .get(&tool.name)
                .ok_or_else(|| SkillError::MissingTool {
                    skill: manifest.id.clone(),
                    tool: tool.name.clone(),
                    path: dependency_path(&manifests, roots, &manifest.id),
                })?;
            if available.version < tool.min_version {
                return Err(SkillError::IncompatibleVersion {
                    skill: manifest.id.clone(),
                    dependency: tool.name.clone(),
                    required: format!(">={}", tool.min_version),
                    available: available.version.to_string(),
                });
            }
            if let Some(expected) = &tool.hash {
                if expected != &available.hash {
                    return Err(SkillError::HashMismatch {
                        subject: tool.name.clone(),
                        expected: expected.clone(),
                        actual: available.hash.clone(),
                    });
                }
            }
            if tool.exclusive {
                if let Some(first) = exclusive.insert(tool.name.clone(), manifest.id.clone()) {
                    return Err(SkillError::Conflict {
                        first,
                        second: manifest.id.clone(),
                        resource: tool.name.clone(),
                    });
                }
            }
        }

        let digest = digest(manifest);
        digests.insert(manifest.id.clone(), digest.clone());
        pins.push(SkillPin {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            digest,
        });
    }

    let set_digest = set_digest(&pins);
    Ok(ResolvedSet {
        pins,
        order,
        digest: set_digest,
    })
}

fn visit(
    id: &str,
    manifests: &BTreeMap<String, &SkillManifest>,
    visiting: &mut Vec<String>,
    visited: &mut Vec<String>,
    order: &mut Vec<String>,
) -> Result<(), SkillError> {
    if visited.iter().any(|node| node == id) {
        return Ok(());
    }
    if let Some(position) = visiting.iter().position(|node| node == id) {
        let mut path = visiting[position..].to_vec();
        path.push(id.to_string());
        return Err(SkillError::DependencyCycle { path });
    }

    let manifest = manifests
        .get(id)
        .copied()
        .ok_or_else(|| SkillError::MissingTool {
            skill: visiting.last().cloned().unwrap_or_default(),
            tool: id.to_string(),
            path: visiting.clone(),
        })?;

    visiting.push(id.to_string());
    for dependency in &manifest.dependencies {
        visit(&dependency.id, manifests, visiting, visited, order)?;
    }
    visiting.pop();
    visited.push(id.to_string());
    order.push(id.to_string());
    Ok(())
}

fn path_to(id: &str) -> Vec<String> {
    vec![id.to_string()]
}

/// Root-to-target dependency path, used to explain a missing tool.
fn dependency_path(
    manifests: &BTreeMap<String, &SkillManifest>,
    roots: &[&str],
    target: &str,
) -> Vec<String> {
    fn walk(
        id: &str,
        manifests: &BTreeMap<String, &SkillManifest>,
        target: &str,
        stack: &mut Vec<String>,
    ) -> bool {
        stack.push(id.to_string());
        if id == target {
            return true;
        }
        if let Some(manifest) = manifests.get(id) {
            for dependency in &manifest.dependencies {
                if stack.iter().any(|node| node == &dependency.id) {
                    continue;
                }
                if walk(&dependency.id, manifests, target, stack) {
                    return true;
                }
            }
        }
        stack.pop();
        false
    }

    for root in roots {
        let mut stack = Vec::new();
        if walk(root, manifests, target, &mut stack) {
            return stack;
        }
    }
    path_to(target)
}

/// Deterministic digest of one manifest.
pub fn digest(manifest: &SkillManifest) -> String {
    let encoded = serde_json::to_string(manifest).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(encoded.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn set_digest(pins: &[SkillPin]) -> String {
    let mut hasher = Sha256::new();
    for pin in pins {
        hasher.update(pin.id.as_bytes());
        hasher.update(b"@");
        hasher.update(pin.version.as_bytes());
        hasher.update(b"#");
        hasher.update(pin.digest.as_bytes());
        hasher.update(b";");
    }
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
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
    fn an_unsupported_app_version_is_reported() {
        let mut root = base_manifest("root");
        root.supported_app_versions = vec!["2.0.0".to_string()];
        assert!(matches!(
            resolve(&[root], &["root"], &env()),
            Err(SkillError::UnsupportedAppVersion { .. })
        ));
    }
}
