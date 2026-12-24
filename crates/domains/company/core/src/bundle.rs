//! Team bundles of the local catalog: `<catalog>/teams/<key>/`, read only when
//! every file matches its manifest.

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

use serde::de::DeserializeOwned;
use windagent_company_api::{ConnectorAccount, Department, EmployeeProfile, TeamInfo};
use windagent_schedule_api::Schedule;
use windagent_text::sha256_hex;

pub const TEAM_FILE: &str = "TEAM.json";
pub const DEPARTMENTS_FILE: &str = "departments.json";
pub const EMPLOYEES_FILE: &str = "employees.json";
pub const ROUTINES_FILE: &str = "routines.json";
pub const ACCOUNTS_FILE: &str = "accounts.json";
pub const BUDGETS_FILE: &str = "budgets.json";
pub const MANIFEST_FILE: &str = "manifest.sha256";
pub const REQUIRED_FILES: [&str; 4] = [TEAM_FILE, DEPARTMENTS_FILE, EMPLOYEES_FILE, ROUTINES_FILE];

pub(crate) struct BundleData {
    info: TeamInfo,
    pub departments: Vec<Department>,
    pub employees: Vec<EmployeeProfile>,
    pub connectors: Vec<ConnectorAccount>,
    pub schedules: Vec<Schedule>,
}

impl BundleData {
    fn empty(key: &str, version: &str) -> Self {
        Self {
            info: TeamInfo {
                key: key.to_string(),
                version: version.to_string(),
                name: String::new(),
                description: String::new(),
                includes: Vec::new(),
            },
            departments: Vec::new(),
            employees: Vec::new(),
            connectors: Vec::new(),
            schedules: Vec::new(),
        }
    }
}

/// Scans `<catalog_dir>/teams/*/TEAM.json`, skipping malformed entries and
/// returning valid teams sorted by key.
#[must_use]
pub fn list_teams(catalog_dir: &Path) -> Vec<TeamInfo> {
    let mut teams = Vec::new();
    let teams_root = catalog_dir.join(windagent_disk::TEAMS_CATALOG_DIR);
    let Ok(entries) = fs::read_dir(&teams_root) else {
        return teams;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(key) = name.to_str() else {
            continue;
        };
        let Ok(dir) = bundle_dir(catalog_dir, key) else {
            continue;
        };
        let path = dir.join(TEAM_FILE);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || is_reparse(&metadata) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(info) = serde_json::from_slice::<TeamInfo>(&bytes) else {
            continue;
        };
        teams.push(info);
    }
    teams.sort_by(|left, right| left.key.cmp(&right.key));
    teams
}

fn validate_team_key(key: &str) -> Result<(), String> {
    let mut components = Path::new(key).components();
    let Some(Component::Normal(name)) = components.next() else {
        return Err(format!("invalid team key '{key}'"));
    };
    if components.next().is_some()
        || name.to_str() != Some(key)
        || key.is_empty()
        || key.starts_with('.')
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(format!("invalid team key '{key}'"));
    }
    Ok(())
}

pub fn bundle_dir(catalog_dir: &Path, key: &str) -> Result<PathBuf, String> {
    validate_team_key(key)?;
    let teams_root = catalog_dir.join(windagent_disk::TEAMS_CATALOG_DIR);
    let canonical_root =
        fs::canonicalize(&teams_root).map_err(|_| format!("team bundle '{key}' not found"))?;
    let resolved = fs::canonicalize(canonical_root.join(key))
        .map_err(|_| format!("team bundle '{key}' not found"))?;
    if !resolved.starts_with(&canonical_root) {
        return Err(format!(
            "team bundle '{key}' escapes the catalog teams directory"
        ));
    }
    Ok(resolved)
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn resolve_bundle_entry(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = safe_relative_path(root, relative)?;
    let mut current = root.to_path_buf();
    let Ok(relative_path) = path.strip_prefix(root) else {
        return Err(format!("manifest path '{relative}' escapes the bundle"));
    };
    for component in relative_path.components() {
        let Component::Normal(part) = component else {
            return Err(format!(
                "manifest path '{relative}' must not contain parent or root components"
            ));
        };
        current.push(part);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("manifest entry '{relative}' is missing"));
            }
            Err(error) => {
                return Err(format!(
                    "manifest entry '{relative}' is unreadable: {error}"
                ));
            }
        };
        if metadata.file_type().is_symlink() || is_reparse(&metadata) {
            return Err(format!(
                "manifest entry '{relative}' is a symbolic link or reparse point"
            ));
        }
    }
    let canonical = fs::canonicalize(&current)
        .map_err(|error| format!("manifest entry '{relative}' is unreadable: {error}"))?;
    if !canonical.starts_with(root) {
        return Err(format!("manifest entry '{relative}' escapes the bundle"));
    }
    Ok(canonical)
}

fn safe_relative_path(base: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if relative.trim().is_empty() || path.is_absolute() {
        return Err(format!("manifest path '{relative}' must be relative"));
    }
    let mut out = base.to_path_buf();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => {
                return Err(format!(
                    "manifest path '{relative}' must not contain parent or root components"
                ));
            }
        }
    }
    Ok(out)
}

pub fn verify_manifest(bundle_dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let root = fs::canonicalize(bundle_dir)
        .map_err(|error| format!("cannot resolve bundle directory: {error}"))?;
    let manifest_path = match resolve_bundle_entry(&root, MANIFEST_FILE) {
        Ok(path) => path,
        Err(reason) => return Err(format!("cannot read manifest.sha256: {reason}")),
    };
    let manifest_meta = fs::symlink_metadata(&manifest_path)
        .map_err(|error| format!("cannot read manifest.sha256: {error}"))?;
    if !manifest_meta.is_file() {
        return Err("cannot read manifest.sha256: not a file".to_string());
    }
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read manifest.sha256: {error}"))?;
    let mut files = BTreeMap::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let Some((hash, relative)) = line.split_once("  ") else {
            return Err(format!(
                "malformed manifest.sha256 line {}: {line}",
                index + 1
            ));
        };
        let hash = hash.trim();
        let relative = relative.trim();
        if relative.is_empty() || relative == MANIFEST_FILE {
            return Err(format!("invalid manifest path '{relative}'"));
        }
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("invalid sha256 for '{relative}' in manifest"));
        }
        let path = resolve_bundle_entry(&root, relative)?;
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("manifest entry '{relative}' is missing: {error}"))?;
        if !metadata.is_file() {
            return Err(format!("manifest entry '{relative}' is missing"));
        }
        let bytes = fs::read(&path)
            .map_err(|error| format!("manifest entry '{relative}' is unreadable: {error}"))?;
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(hash) {
            return Err(format!(
                "sha256 mismatch for '{relative}': manifest {hash}, actual {actual}"
            ));
        }
        files.insert(relative.to_string(), bytes);
    }
    Ok(files)
}

fn parse_file<T: DeserializeOwned>(
    files: &BTreeMap<String, Vec<u8>>,
    name: &str,
    team_key: &str,
) -> Result<T, String> {
    let bytes = files
        .get(name)
        .ok_or_else(|| format!("manifest for '{team_key}' does not list required file {name}"))?;
    serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid {name} for '{team_key}': {error}"))
}

fn parse_bundle(catalog_dir: &Path, key: &str, version: &str) -> Result<BundleData, String> {
    let dir = bundle_dir(catalog_dir, key)?;
    if !dir.is_dir() {
        return Err(format!("team bundle '{key}' not found"));
    }
    let files = verify_manifest(&dir)?;
    let info: TeamInfo = parse_file(&files, TEAM_FILE, key)?;
    if info.key != key || info.version != version {
        return Err(format!(
            "team bundle for '{key}@{version}' declares '{}@{}'",
            info.key, info.version
        ));
    }
    for required in REQUIRED_FILES {
        if !files.contains_key(required) {
            return Err(format!(
                "manifest for '{key}' does not list required file {required}"
            ));
        }
    }
    if !files.contains_key(BUDGETS_FILE) && dir.join(BUDGETS_FILE).exists() {
        return Err(format!(
            "team '{key}' contains budgets.json not listed in manifest.sha256"
        ));
    }
    if files.contains_key(BUDGETS_FILE) {
        return Err(format!(
            "team '{key}' budgets.json is not supported; configure budgets in settings"
        ));
    }
    if !files.contains_key(ACCOUNTS_FILE) && dir.join(ACCOUNTS_FILE).exists() {
        return Err(format!(
            "team '{key}' contains accounts.json not listed in manifest.sha256"
        ));
    }
    let departments = parse_file(&files, DEPARTMENTS_FILE, key)?;
    let employees = parse_file(&files, EMPLOYEES_FILE, key)?;
    let schedules = parse_file(&files, ROUTINES_FILE, key)?;
    let connectors = match files.get(ACCOUNTS_FILE) {
        Some(bytes) => serde_json::from_slice(bytes)
            .map_err(|error| format!("invalid {ACCOUNTS_FILE} for '{key}': {error}"))?,
        None => Vec::new(),
    };
    Ok(BundleData {
        info,
        departments,
        employees,
        connectors,
        schedules,
    })
}

fn parse_include_pin(include: &str) -> Result<(String, String), String> {
    let Some((key, version)) = include.rsplit_once('@') else {
        return Err(format!(
            "invalid include pin '{include}'; expected key@version"
        ));
    };
    if key.trim().is_empty() || version.trim().is_empty() {
        return Err(format!(
            "invalid include pin '{include}'; expected key@version"
        ));
    }
    Ok((key.to_string(), version.to_string()))
}

fn collect_bundle(
    catalog_dir: &Path,
    key: &str,
    version: &str,
    stack: &mut Vec<String>,
    visited: &mut BTreeMap<String, String>,
    merged: &mut BundleData,
) -> Result<(), String> {
    if stack.iter().any(|current| current == key) {
        return Err(format!("catalog include cycle at '{key}'"));
    }
    if let Some(existing) = visited.get(key) {
        if existing == version {
            return Ok(());
        }
        return Err(format!(
            "catalog includes pin conflicting versions for '{key}': {existing} and {version}"
        ));
    }
    stack.push(key.to_string());
    let bundle = parse_bundle(catalog_dir, key, version)?;
    if stack.len() == 1 {
        merged.info = bundle.info.clone();
    }
    merged.departments.extend(bundle.departments);
    merged.employees.extend(bundle.employees);
    merged.connectors.extend(bundle.connectors);
    merged.schedules.extend(bundle.schedules);
    for include in &bundle.info.includes {
        let (include_key, include_version) = parse_include_pin(include)?;
        collect_bundle(
            catalog_dir,
            &include_key,
            &include_version,
            stack,
            visited,
            merged,
        )?;
    }
    stack.pop();
    visited.insert(key.to_string(), version.to_string());
    Ok(())
}

pub(crate) fn load_bundle_tree(
    catalog_dir: &Path,
    key: &str,
    version: &str,
) -> Result<BundleData, String> {
    let mut merged = BundleData::empty(key, version);
    let mut stack = Vec::new();
    let mut visited = BTreeMap::new();
    collect_bundle(
        catalog_dir,
        key,
        version,
        &mut stack,
        &mut visited,
        &mut merged,
    )?;
    Ok(merged)
}
