//! Secret file detection (SEC-G3-004).

use crate::action::CanonicalPath;

/// Whether the file name or path matches the fixed secret list. `*.sqlite3` is
/// not in this list because it only counts inside a configured secret directory;
/// use [`is_secret_path`] for the complete check.
#[must_use]
pub fn is_secret_file_name(path: &str) -> bool {
    let name = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".pfx")
        || name.ends_with(".p12")
        || name.ends_with(".kdbx")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || (name.starts_with("credentials") && name.ends_with(".json"))
        || name.starts_with("secrets.")
        || name == ".npmrc"
        || name == ".pypirc"
        || name == ".git-credentials"
}

/// Full SEC-G3-004 check: name patterns plus `*.sqlite3` when the file lives
/// under one of the configured secret directories.
#[must_use]
pub fn is_secret_path(path: &str, secret_dirs: &[CanonicalPath]) -> bool {
    if is_secret_file_name(path) {
        return true;
    }
    let candidate = CanonicalPath::new(path);
    candidate.as_str().ends_with(".sqlite3")
        && secret_dirs
            .iter()
            .any(|directory| candidate.is_within(directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_file_names_are_case_insensitive() {
        for path in [
            ".env",
            ".env.local",
            r"C:\Workspace\.ENV",
            "cert.pem",
            "server.KEY",
            "bundle.pfx",
            "bundle.p12",
            "vault.kdbx",
            "id_rsa",
            "id_rsa.pub",
            "id_ed25519",
            r"C:\Users\Admin\.ssh\id_ed25519",
            "credentials.json",
            "credentials.prod.json",
            "secrets.yaml",
            "secrets.txt",
            ".npmrc",
            ".pypirc",
            ".git-credentials",
        ] {
            assert!(is_secret_file_name(path), "{path}");
        }
        for path in [
            "notes.txt",
            "environment.md",
            "credentials.txt",
            "app.sqlite3",
            "id_card.txt",
            ".envrc",
        ] {
            assert!(!is_secret_file_name(path), "{path}");
        }
    }

    #[test]
    fn sqlite_is_secret_only_in_configured_directories() {
        let dirs = [CanonicalPath::new(r"C:\Workspace\data")];
        assert!(is_secret_path(r"C:\Workspace\data\app.sqlite3", &dirs));
        assert!(!is_secret_path(r"C:\Workspace\other\app.sqlite3", &dirs));
        assert!(!is_secret_path(r"C:\Workspace\data\app.sqlite3", &[]));
        assert!(is_secret_path(r"C:\Workspace\.env", &[]));
    }
}
