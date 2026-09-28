//! Canonical resource identity (WA04.P3.T2).
//!
//! A resource key is the *global* identity of the thing two workers could
//! fight over. The rules normalize path-like keys (separators, drive case,
//! `.`/`..`) and scope-style keys (browser context/tab, desktop interaction) so
//! a different spelling of the same resource cannot create a second writer.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Editor,
    Project,
    File,
    BinaryAsset,
    Desktop,
    BrowserContext,
    BrowserTab,
    Gpu,
    Encoder,
    Disk,
    Screen,
    Audio,
    Recording,
}

impl ResourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ResourceKind::Editor => "editor",
            ResourceKind::Project => "project",
            ResourceKind::File => "file",
            ResourceKind::BinaryAsset => "binary_asset",
            ResourceKind::Desktop => "desktop",
            ResourceKind::BrowserContext => "browser_context",
            ResourceKind::BrowserTab => "browser_tab",
            ResourceKind::Gpu => "gpu",
            ResourceKind::Encoder => "encoder",
            ResourceKind::Disk => "disk",
            ResourceKind::Screen => "screen",
            ResourceKind::Audio => "audio",
            ResourceKind::Recording => "recording",
        }
    }

    const fn is_path_like(self) -> bool {
        matches!(
            self,
            ResourceKind::Editor
                | ResourceKind::Project
                | ResourceKind::File
                | ResourceKind::BinaryAsset
        )
    }

    const fn is_scope_like(self) -> bool {
        matches!(
            self,
            ResourceKind::BrowserContext | ResourceKind::BrowserTab
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ResourceKey {
    pub kind: ResourceKind,
    pub canonical: String,
}

impl ResourceKey {
    pub fn as_string(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.canonical)
    }
}

impl fmt::Display for ResourceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceError {
    Empty,
    /// A path key escaped above its anchor with `..`.
    EscapesAnchor(String),
    Invalid(String),
}

impl fmt::Display for ResourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResourceError::Empty => write!(f, "resource key is empty"),
            ResourceError::EscapesAnchor(value) => {
                write!(f, "resource path escapes its anchor: {value}")
            }
            ResourceError::Invalid(value) => write!(f, "invalid resource key: {value}"),
        }
    }
}

impl std::error::Error for ResourceError {}

/// Canonicalize `raw` for `kind`. Two outputs are equal exactly when they name
/// the same resource.
pub fn canonicalize(kind: ResourceKind, raw: &str) -> Result<ResourceKey, ResourceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ResourceError::Empty);
    }
    let canonical = if kind.is_path_like() {
        normalize_path(trimmed)?
    } else if kind.is_scope_like() {
        normalize_scope(trimmed)
    } else {
        // Device/infrastructure identities: trim + lowercase, keep separators.
        normalize_token(trimmed)
    };
    if canonical.is_empty() {
        return Err(ResourceError::Empty);
    }
    Ok(ResourceKey { kind, canonical })
}

fn normalize_path(raw: &str) -> Result<String, ResourceError> {
    let unified = raw.replace('\\', "/");
    if unified.contains('\0') {
        return Err(ResourceError::Invalid(raw.to_string()));
    }
    let mut prefix = String::new();
    let mut body = unified.as_str();
    if let Some(colon) = body.find(':') {
        // Windows drive prefix like `C:`.
        let (drive, rest) = body.split_at(colon);
        if drive.len() == 1 && rest.starts_with(':') {
            prefix = format!("{}:", drive.to_ascii_lowercase());
            body = rest[1..].trim_start_matches('/');
        }
    }
    let mut parts: Vec<String> = Vec::new();
    for component in body.split('/') {
        match component {
            "" | "." => continue,
            ".." => {
                if parts.pop().is_none() {
                    return Err(ResourceError::EscapesAnchor(raw.to_string()));
                }
            }
            other => parts.push(other.to_ascii_lowercase()),
        }
    }
    let joined = parts.join("/");
    let canonical = if prefix.is_empty() {
        joined
    } else if joined.is_empty() {
        prefix
    } else {
        format!("{prefix}/{joined}")
    };
    if canonical.is_empty() {
        return Err(ResourceError::Empty);
    }
    Ok(canonical)
}

fn normalize_scope(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .map(|part| part.trim().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

fn normalize_token(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_aliases_collapse_to_one_key() {
        let a = canonicalize(ResourceKind::Editor, "C:\\Repo\\..\\Repo\\src/").unwrap();
        let b = canonicalize(ResourceKind::Editor, "c:/repo/src").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.canonical, "c:/repo/src");
    }

    #[test]
    fn escaping_the_anchor_is_rejected() {
        assert_eq!(
            canonicalize(ResourceKind::File, "../secret.txt"),
            Err(ResourceError::EscapesAnchor("../secret.txt".to_string()))
        );
    }

    #[test]
    fn a_browser_tab_cannot_alias_its_context() {
        let context = canonicalize(ResourceKind::BrowserContext, "Profile 1").unwrap();
        let tab = canonicalize(ResourceKind::BrowserTab, "profile 1/ tab a ").unwrap();
        assert_ne!(context, tab);
        assert_eq!(tab.canonical, "profile 1/tab a");
        let alias = canonicalize(ResourceKind::BrowserTab, "Profile 1\\Tab A").unwrap();
        assert_eq!(tab, alias, "case/separator aliases share one identity");
    }

    #[test]
    fn desktop_is_a_singleton() {
        let a = canonicalize(ResourceKind::Desktop, " Desktop  Interaction ").unwrap();
        let b = canonicalize(ResourceKind::Desktop, "desktop interaction").unwrap();
        assert_eq!(a, b);
    }
}
