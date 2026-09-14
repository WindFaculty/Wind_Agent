//! Language vocabulary and packs (P17.4). A pack carries the deterministic
//! classification a parser needs: extensions, test path markers and test
//! attributes. Parsing itself stays in the adapter layer.

pub mod rust;

use crate::domain::DocumentationKind;

/// Source languages the index understands. P17 ships Rust; Python arrives
/// with the P20 language pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Language {
    Rust,
    Python,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::Rust, Self::Python];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|language| language.as_str() == value)
    }

    /// The language of a file extension (adapter-facing, no filesystem).
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "py" => Some(Self::Python),
            _ => None,
        }
    }
}

/// Deterministic classification for one language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguagePack {
    pub language: Language,
    pub extensions: &'static [&'static str],
    /// Path segments that mark integration tests (`tests/`).
    pub test_path_segments: &'static [&'static str],
    /// Attributes that mark a function as a test (`#[test]`).
    pub test_attributes: &'static [&'static str],
}

const RUST_PACK: LanguagePack = rust::RUST_PACK;
const PYTHON_PACK: LanguagePack = LanguagePack {
    language: Language::Python,
    extensions: &["py"],
    test_path_segments: &["tests", "test"],
    test_attributes: &[],
};

pub fn pack(language: Language) -> &'static LanguagePack {
    match language {
        Language::Rust => &RUST_PACK,
        Language::Python => &PYTHON_PACK,
    }
}

/// Normalize a path to `/` separators.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// The language of a path, when it is a known source file.
pub fn language_for_path(path: &str) -> Option<Language> {
    let path = normalize_path(path);
    let file = path.rsplit('/').next().unwrap_or(path.as_str());
    let extension = file.rsplit_once('.')?.1;
    Language::from_extension(extension)
}

/// True when the path points at a supported source file.
pub fn is_source_path(path: &str) -> bool {
    language_for_path(path).is_some()
}

/// True when the path lives in a language-specific test location.
pub fn is_test_path(path: &str) -> bool {
    let Some(language) = language_for_path(path) else {
        return false;
    };
    let normalized = normalize_path(path);
    let segments: Vec<&str> = normalized.split('/').collect();
    pack(language)
        .test_path_segments
        .iter()
        .any(|marker| segments.iter().any(|segment| segment == marker))
}

/// True when the path is a Cargo/package manifest.
pub fn is_config_path(path: &str) -> bool {
    let file = normalize_path(path);
    let file = file.rsplit('/').next().unwrap_or(file.as_str());
    file == "Cargo.toml"
}

/// True when the path is documentation the index tracks.
pub fn is_documentation_path(path: &str) -> bool {
    let file = normalize_path(path);
    let file = file.rsplit('/').next().unwrap_or(file.as_str());
    file.to_ascii_lowercase().ends_with(".md")
}

/// Classify one documentation path (P17.7).
pub fn documentation_kind(path: &str) -> DocumentationKind {
    let file = normalize_path(path);
    let file = file.rsplit('/').next().unwrap_or(file.as_str());
    match file.to_ascii_lowercase().as_str() {
        "readme.md" => DocumentationKind::Readme,
        "architecture.md" => DocumentationKind::Architecture,
        _ => DocumentationKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_detection_uses_the_extension() {
        assert_eq!(language_for_path("src/lib.rs"), Some(Language::Rust));
        assert_eq!(language_for_path("a\\b\\main.py"), Some(Language::Python));
        assert_eq!(language_for_path("README.md"), None);
    }

    #[test]
    fn test_paths_are_per_language() {
        assert!(is_test_path("crates/x/tests/completion.rs"));
        assert!(is_test_path("tests/test_flow.py"));
        assert!(!is_test_path("src/execution/tool_step.rs"));
        assert!(!is_test_path("README.md"));
    }

    #[test]
    fn documentation_kinds_are_classified() {
        assert_eq!(
            documentation_kind("core/agent/README.md"),
            DocumentationKind::Readme
        );
        assert_eq!(
            documentation_kind("core/agent/ARCHITECTURE.md"),
            DocumentationKind::Architecture
        );
        assert_eq!(
            documentation_kind("docs/notes.md"),
            DocumentationKind::Other
        );
        assert!(is_documentation_path("docs/notes.md"));
        assert!(is_config_path("core/agent/wind-agent/Cargo.toml"));
        assert!(!is_config_path("core/agent/wind-agent/src/lib.rs"));
    }
}
