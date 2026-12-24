/// Normalise a path for comparisons and the action hash: strip quotes and the
/// `\\?\` prefix, use `\` separators and lower case.
#[must_use]
pub fn normalize_path(path: &str) -> String {
    let mut path = path.trim();
    if path.len() >= 2
        && ((path.starts_with('"') && path.ends_with('"'))
            || (path.starts_with('\'') && path.ends_with('\'')))
    {
        path = &path[1..path.len() - 1];
    }
    let path = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    };
    path.replace('/', "\\").to_lowercase()
}
