//! Paths compared the way Windows does, without regard to case.

use std::path::{Component, Path, PathBuf};

/// Case-insensitive equality of two absolute paths.
pub fn paths_equal_ci(left: &Path, right: &Path) -> bool {
    let left: Vec<_> = left.components().collect();
    let right: Vec<_> = right.components().collect();
    left.len() == right.len() && left.iter().zip(&right).all(|(a, b)| component_eq(*a, *b))
}

/// Returns the suffix of `path` below `root`, case-insensitively.
pub fn relative_under(root: &Path, path: &Path) -> Option<PathBuf> {
    let root_components: Vec<_> = root.components().collect();
    let path_components: Vec<_> = path.components().collect();
    if path_components.len() < root_components.len() {
        return None;
    }
    if !root_components
        .iter()
        .zip(&path_components)
        .all(|(a, b)| component_eq(*a, *b))
    {
        return None;
    }
    Some(path_components[root_components.len()..].iter().collect())
}

/// Display form of a path with forward slashes.
pub fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Remove the `\\?\` / `\\?\UNC\` verbatim prefixes from a canonical path.
pub fn strip_verbatim(path: &Path) -> PathBuf {
    let display = path.as_os_str().to_string_lossy();
    if let Some(rest) = display.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = display.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Component-wise comparison: case-insensitive on Windows, exact on POSIX.
fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str()
            .to_string_lossy()
            .to_lowercase()
            .eq(&right.as_os_str().to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        left.as_os_str() == right.as_os_str()
    }
}
