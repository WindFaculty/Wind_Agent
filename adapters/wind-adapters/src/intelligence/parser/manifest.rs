//! Cargo manifest extraction (P17.7): package identity and declared
//! dependencies become config facts and `depends_on` edges.

use wind_code_intelligence::{ConfigKind, ConfigRecord, PackageRecord};

#[derive(Debug, Clone, Default)]
pub struct ParsedManifest {
    pub package: Option<PackageRecord>,
}

pub fn parse_cargo_manifest(path: &str, content: &str) -> ParsedManifest {
    let Ok(value) = content.parse::<toml::Value>() else {
        return ParsedManifest::default();
    };
    let Some(table) = value.as_table() else {
        return ParsedManifest::default();
    };
    let Some(name) = table
        .get("package")
        .and_then(|package| package.as_table())
        .and_then(|package| package.get("name"))
        .and_then(|name| name.as_str())
    else {
        // A virtual workspace manifest has no package; config facts still
        // record the file.
        return ParsedManifest::default();
    };

    let manifest_path = wind_code_intelligence::language::normalize_path(path);
    let root = manifest_path
        .rsplit_once('/')
        .map(|(directory, _)| directory.to_string())
        .unwrap_or_default();
    let mut dependencies = Vec::new();
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = table.get(section).and_then(|section| section.as_table()) {
            dependencies.extend(table.keys().cloned());
        }
    }
    dependencies.sort();
    dependencies.dedup();

    ParsedManifest {
        package: Some(PackageRecord {
            name: name.to_string(),
            manifest_path,
            root,
            dependencies,
        }),
    }
}

pub fn config_record(path: &str) -> ConfigRecord {
    ConfigRecord {
        path: wind_code_intelligence::language::normalize_path(path),
        kind: ConfigKind::CargoManifest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_package_and_dependencies() {
        let content = "[package]\nname = \"wind-x\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n\n[dev-dependencies]\ntempfile = \"3\"\n";
        let parsed = parse_cargo_manifest("core/x/wind-x/Cargo.toml", content);
        let package = parsed.package.expect("package");
        assert_eq!(package.name, "wind-x");
        assert_eq!(package.root, "core/x/wind-x");
        assert_eq!(package.dependencies, vec!["serde", "tempfile"]);
    }

    #[test]
    fn virtual_workspace_manifest_has_no_package() {
        let parsed = parse_cargo_manifest("Cargo.toml", "[workspace]\nmembers = []\n");
        assert!(parsed.package.is_none());
    }
}
