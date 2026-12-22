//! Project manifests: Cargo, package.json, tsconfig/jsconfig, pyproject.

use std::collections::HashMap;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// `Cargo.toml`, `package.json`, `tsconfig*.json`/`jsconfig.json`, `pyproject.toml`.
#[must_use]
pub fn is_manifest(path: &str) -> bool {
    manifest_kind(path).is_some()
}

fn manifest_kind(path: &str) -> Option<Kind> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == "Cargo.toml" {
        return Some(Kind::Cargo);
    }
    if name == "package.json" {
        return Some(Kind::PackageJson);
    }
    if name == "pyproject.toml" {
        return Some(Kind::Pyproject);
    }
    if name == "jsconfig.json" || (name.starts_with("tsconfig") && name.ends_with(".json")) {
        return Some(Kind::TsConfig);
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cargo,
    PackageJson,
    TsConfig,
    Pyproject,
}

/// Facts of one manifest; `None` when it says nothing useful or cannot be parsed.
#[must_use]
pub fn read_manifest(path: &str, text: &str) -> Option<ManifestFacts> {
    let path = path.replace('\\', "/");
    let kind = manifest_kind(&path)?;
    let manifest = match kind {
        Kind::Cargo => Manifest::Cargo(parse_cargo(text)?),
        Kind::PackageJson => Manifest::PackageJson(parse_package_json(text)?),
        Kind::TsConfig => Manifest::TsConfig(parse_tsconfig(text)?),
        Kind::Pyproject => Manifest::PyProject(parse_pyproject(text)?),
    };
    let digest = Sha256::digest(text.as_bytes());
    let mut content_hash = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        content_hash.push(HEX[usize::from(byte >> 4)] as char);
        content_hash.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    Some(ManifestFacts {
        path,
        content_hash,
        kind: manifest,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFacts {
    pub path: String,
    pub content_hash: String,
    pub kind: Manifest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Manifest {
    Cargo(CargoManifest),
    PackageJson(PackageManifest),
    TsConfig(TsConfig),
    PyProject(PyProject),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CargoManifest {
    pub package_name: Option<String>,
    pub lib_name: Option<String>,
    pub lib_path: Option<String>,
    pub bin_paths: Vec<String>,
    pub workspace_members: Vec<String>,
    pub workspace_dependencies: Vec<CargoDependency>,
    pub dependencies: Vec<CargoDependency>,
    /// Regular `[dependencies]` only, without dev/build dependencies.
    pub normal_dependencies: Vec<CargoDependency>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoDependency {
    pub name: String,
    pub package: Option<String>,
    pub workspace: bool,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageManifest {
    pub name: Option<String>,
    pub main: Option<String>,
    pub module: Option<String>,
    pub types: Option<String>,
    /// `(subpath, target)` pairs; conditions flattened to target candidates.
    pub exports: Vec<(String, String)>,
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TsConfig {
    pub base_url: Option<String>,
    pub paths: Vec<(String, Vec<String>)>,
    pub extends: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PyProject {
    pub name: Option<String>,
    pub packages: Vec<String>,
    pub package_dirs: Vec<String>,
    pub src_layout: bool,
}

// ---------------------------------------------------------------------------
// Minimal TOML reader (enough for Cargo.toml and pyproject.toml).

#[derive(Debug, Clone)]
enum TomlValue {
    Str(String),
    Bool(bool),
    Array(Vec<TomlValue>),
    Table(HashMap<String, TomlValue>),
    Other,
}

impl TomlValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            TomlValue::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            TomlValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[TomlValue]> {
        match self {
            TomlValue::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_table(&self) -> Option<&HashMap<String, TomlValue>> {
        match self {
            TomlValue::Table(t) => Some(t),
            _ => None,
        }
    }
}

fn strip_toml_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut quote = None;
    let mut escaped = false;
    for ch in line.chars() {
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '#' {
            break;
        } else {
            if ch == '"' || ch == '\'' {
                quote = Some(ch);
            }
            out.push(ch);
        }
    }
    out
}

fn bracket_depth(text: &str) -> i32 {
    let mut depth = 0i32;
    let mut quote = None;
    let mut escaped = false;
    for ch in text.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth.max(0)
}

fn split_dotted(key: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in key.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '.' {
            parts.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() || parts.is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            c if c == separator && depth == 0 => {
                out.push(&text[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

fn unquote(raw: &str) -> String {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut escaped = false;
        for ch in inner.chars() {
            if escaped {
                match ch {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    other => out.push(other),
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if let Some(inner) = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return inner.to_string();
    }
    if let Some(inner) = s.strip_prefix("r#\"").and_then(|x| x.strip_suffix("\"#")) {
        return inner.to_string();
    }
    if let Some(inner) = s.strip_prefix("r\"").and_then(|x| x.strip_suffix('"')) {
        return inner.to_string();
    }
    s.to_string()
}

fn parse_toml_value(raw: &str) -> TomlValue {
    let s = raw.trim();
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
        || (s.starts_with("r#\"") && s.ends_with("\"#"))
        || (s.starts_with("r\"") && s.ends_with('"'))
    {
        return TomlValue::Str(unquote(s));
    }
    if s == "true" || s == "false" {
        return TomlValue::Bool(s == "true");
    }
    if let Some(inner) = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        let items = split_top_level(inner, ',')
            .into_iter()
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(parse_toml_value)
            .collect();
        return TomlValue::Array(items);
    }
    if let Some(inner) = s.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        let mut map = HashMap::new();
        for entry in split_top_level(inner, ',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if let Some((key, value)) = split_key_value(entry) {
                let value = parse_toml_value(value);
                insert_dotted(&mut map, &split_dotted(key), value);
            }
        }
        return TomlValue::Table(map);
    }
    TomlValue::Other
}

fn split_key_value(entry: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    let mut depth = 0i32;
    let mut escaped = false;
    for (idx, ch) in entry.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            '=' if depth == 0 => {
                return Some((entry[..idx].trim(), entry[idx + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

fn insert_dotted(map: &mut HashMap<String, TomlValue>, path: &[String], value: TomlValue) {
    if path.is_empty() {
        return;
    }
    if path.len() == 1 {
        map.insert(path[0].clone(), value);
        return;
    }
    let entry = map
        .entry(path[0].clone())
        .or_insert_with(|| TomlValue::Table(HashMap::new()));
    if !matches!(entry, TomlValue::Table(_)) {
        *entry = TomlValue::Table(HashMap::new());
    }
    if let TomlValue::Table(inner) = entry {
        insert_dotted(inner, &path[1..], value);
    }
}

struct TomlStatements {
    table: Vec<String>,
    key: Vec<String>,
    value: TomlValue,
}

fn toml_statements(text: &str) -> Vec<TomlStatements> {
    let mut out = Vec::new();
    let mut table: Vec<String> = Vec::new();
    let mut buffer = String::new();
    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line);
        if buffer.is_empty() && line.trim().is_empty() {
            continue;
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(&line);
        if bracket_depth(&buffer) > 0 || !quote_balanced(&buffer) {
            continue;
        }
        let statement = std::mem::take(&mut buffer);
        let trimmed = statement.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(header) = trimmed
            .strip_prefix("[[")
            .and_then(|x| x.strip_suffix("]]"))
        {
            table = split_dotted(header);
            continue;
        }
        if let Some(header) = trimmed.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            table = split_dotted(header);
            continue;
        }
        let Some((key, value)) = split_key_value(trimmed) else {
            continue;
        };
        out.push(TomlStatements {
            table: table.clone(),
            key: split_dotted(key),
            value: parse_toml_value(value),
        });
    }
    out
}

fn quote_balanced(text: &str) -> bool {
    let mut quote = None;
    let mut escaped = false;
    for ch in text.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        }
    }
    quote.is_none()
}

fn parse_cargo(text: &str) -> Option<CargoManifest> {
    let statements = toml_statements(text);
    if statements.is_empty() && !text.contains('[') {
        return None;
    }
    let mut manifest = CargoManifest::default();
    let mut deps: HashMap<String, CargoDependency> = HashMap::new();
    let mut normal_deps: HashMap<String, CargoDependency> = HashMap::new();
    let mut workspace_deps: HashMap<String, CargoDependency> = HashMap::new();
    let dependency_table = |table: &[String]| -> Option<(&'static str, Option<String>)> {
        if table.first().map(String::as_str) == Some("workspace")
            && table.get(1).map(String::as_str) == Some("dependencies")
        {
            let name = if table.len() > 2 {
                Some(table[2].clone())
            } else {
                None
            };
            return Some(("workspace", name));
        }
        let mut idx = 0usize;
        if table.first().map(String::as_str) == Some("target") {
            idx = 2;
        }
        let kind = match table.get(idx).map(String::as_str)? {
            "dependencies" => "normal",
            "dev-dependencies" => "dev",
            "build-dependencies" => "build",
            _ => return None,
        };
        let name = table.get(idx + 1).cloned();
        Some((kind, name))
    };
    for stmt in &statements {
        let table = &stmt.table;
        if table == &vec!["package".to_string()] && stmt.key == vec!["name".to_string()] {
            manifest.package_name = stmt.value.as_str().map(str::to_string);
            continue;
        }
        if table == &vec!["lib".to_string()] {
            match stmt.key.first().map(String::as_str) {
                Some("name") => manifest.lib_name = stmt.value.as_str().map(str::to_string),
                Some("path") => manifest.lib_path = stmt.value.as_str().map(str::to_string),
                _ => {}
            }
            continue;
        }
        if table == &vec!["workspace".to_string()]
            && stmt.key == vec!["members".to_string()]
            && let Some(items) = stmt.value.as_array()
        {
            manifest.workspace_members = items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect();
            continue;
        }
        if table.last().map(String::as_str) == Some("bin") {
            if stmt.key == vec!["path".to_string()]
                && let Some(path) = stmt.value.as_str()
            {
                manifest.bin_paths.push(path.to_string());
            }
            continue;
        }
        if let Some((kind, table_dep)) = dependency_table(table) {
            let (name, attr) = if let Some(name) = table_dep {
                let attr = stmt.key.first().cloned();
                (Some(name), attr)
            } else if stmt.key.len() >= 2 {
                (Some(stmt.key[0].clone()), Some(stmt.key[1].clone()))
            } else if stmt.key.len() == 1 {
                (Some(stmt.key[0].clone()), None)
            } else {
                (None, None)
            };
            let Some(name) = name else {
                continue;
            };
            let map = if kind == "workspace" {
                &mut workspace_deps
            } else {
                &mut deps
            };
            let entry = map.entry(name.clone()).or_insert_with(|| CargoDependency {
                name: name.clone(),
                package: None,
                workspace: false,
                path: None,
            });
            apply_dep_attr(entry, attr.as_deref(), &stmt.value);
            if kind == "normal" {
                let entry = normal_deps
                    .entry(name.clone())
                    .or_insert_with(|| CargoDependency {
                        name: name.clone(),
                        package: None,
                        workspace: false,
                        path: None,
                    });
                apply_dep_attr(entry, attr.as_deref(), &stmt.value);
            }
        }
    }
    let mut dependencies: Vec<CargoDependency> = deps.into_values().collect();
    dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    let mut normal_dependencies: Vec<CargoDependency> = normal_deps.into_values().collect();
    normal_dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    let mut workspace_dependencies: Vec<CargoDependency> = workspace_deps.into_values().collect();
    workspace_dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    manifest.dependencies = dependencies;
    manifest.normal_dependencies = normal_dependencies;
    manifest.workspace_dependencies = workspace_dependencies;
    if manifest.package_name.is_none()
        && manifest.lib_name.is_none()
        && manifest.lib_path.is_none()
        && manifest.bin_paths.is_empty()
        && manifest.workspace_members.is_empty()
        && manifest.dependencies.is_empty()
        && manifest.workspace_dependencies.is_empty()
    {
        return None;
    }
    Some(manifest)
}

fn apply_dep_attr(entry: &mut CargoDependency, attr: Option<&str>, value: &TomlValue) {
    match attr {
        None => {
            if let Some(t) = value.as_table() {
                apply_dep_table(entry, t);
            }
        }
        Some("package") => entry.package = value.as_str().map(str::to_string),
        Some("path") => entry.path = value.as_str().map(str::to_string),
        Some("workspace") => entry.workspace = value.as_bool().unwrap_or(false),
        _ => {}
    }
}

fn apply_dep_table(entry: &mut CargoDependency, table: &HashMap<String, TomlValue>) {
    if let Some(package) = table.get("package").and_then(TomlValue::as_str) {
        entry.package = Some(package.to_string());
    }
    if let Some(path) = table.get("path").and_then(TomlValue::as_str) {
        entry.path = Some(path.to_string());
    }
    if let Some(workspace) = table.get("workspace").and_then(TomlValue::as_bool) {
        entry.workspace = workspace;
    }
}

// ---------------------------------------------------------------------------
// JSON with comments and trailing commas.

fn strip_jsonc(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                let ch = bytes[i];
                out.push(ch as char);
                if ch == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                    out.push(bytes[i] as char);
                } else if ch == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    let chars: Vec<char> = out.chars().collect();
    let mut result = String::with_capacity(chars.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            result.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            result.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
        }
        result.push(ch);
        i += 1;
    }
    result
}

fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&strip_jsonc(text)))
        .ok()
}

fn flatten_exports(prefix: &str, value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::String(s) => out.push((prefix.to_string(), s.clone())),
        Value::Array(items) => {
            for item in items {
                flatten_exports(prefix, item, out);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                if key.starts_with('.') {
                    flatten_exports(key, item, out);
                } else {
                    flatten_exports(prefix, item, out);
                }
            }
        }
        _ => {}
    }
}

fn parse_package_json(text: &str) -> Option<PackageManifest> {
    let value = parse_json(text)?;
    let object = value.as_object()?;
    let string = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_string);
    let mut manifest = PackageManifest {
        name: string("name"),
        main: string("main"),
        module: string("module"),
        types: string("types").or_else(|| string("typings")),
        exports: Vec::new(),
        dependencies: Vec::new(),
    };
    if let Some(exports) = object.get("exports") {
        flatten_exports(".", exports, &mut manifest.exports);
    }
    for key in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        if let Some(deps) = object.get(key).and_then(Value::as_object) {
            manifest.dependencies.extend(deps.keys().cloned());
        }
    }
    manifest.dependencies.sort();
    manifest.dependencies.dedup();
    if manifest.name.is_none()
        && manifest.main.is_none()
        && manifest.module.is_none()
        && manifest.types.is_none()
        && manifest.exports.is_empty()
        && manifest.dependencies.is_empty()
    {
        return None;
    }
    Some(manifest)
}

fn parse_tsconfig(text: &str) -> Option<TsConfig> {
    let value = parse_json(text)?;
    let object = value.as_object()?;
    let mut config = TsConfig {
        base_url: None,
        paths: Vec::new(),
        extends: object
            .get("extends")
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    if let Some(options) = object.get("compilerOptions").and_then(Value::as_object) {
        config.base_url = options
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(paths) = options.get("paths").and_then(Value::as_object) {
            for (pattern, targets) in paths {
                let list: Vec<String> = match targets {
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                    Value::String(s) => vec![s.clone()],
                    _ => Vec::new(),
                };
                if !list.is_empty() {
                    config.paths.push((pattern.clone(), list));
                }
            }
        }
    }
    if config.base_url.is_none() && config.paths.is_empty() && config.extends.is_none() {
        return None;
    }
    Some(config)
}

fn parse_pyproject(text: &str) -> Option<PyProject> {
    let statements = toml_statements(text);
    let mut project = PyProject::default();
    for stmt in &statements {
        let table: Vec<&str> = stmt.table.iter().map(String::as_str).collect();
        let key: Vec<&str> = stmt.key.iter().map(String::as_str).collect();
        if table == ["project"] && key == ["name"] {
            project.name = stmt.value.as_str().map(str::to_string);
        }
        if table == ["tool", "setuptools"]
            && key == ["packages"]
            && let Some(items) = stmt.value.as_array()
        {
            project.packages = items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect();
        }
        if ((table == ["tool", "setuptools", "packages", "find"] && key == ["where"])
            || (table == ["tool", "hatch", "build", "targets", "wheel"] && key == ["packages"]))
            && let Some(items) = stmt.value.as_array()
        {
            for item in items {
                if let Some(dir) = item.as_str() {
                    project.package_dirs.push(dir.to_string());
                    if dir == "src" || dir.ends_with("/src") {
                        project.src_layout = true;
                    }
                }
            }
        }
        if table == ["tool", "setuptools"]
            && key == ["package-dir"]
            && let Some(table) = stmt.value.as_table()
        {
            for dir in table.values().filter_map(TomlValue::as_str) {
                project.package_dirs.push(dir.to_string());
                if dir == "src" || dir.ends_with("/src") {
                    project.src_layout = true;
                }
            }
        }
    }
    if project.name.is_none()
        && project.packages.is_empty()
        && project.package_dirs.is_empty()
        && !project.src_layout
    {
        return None;
    }
    Some(project)
}
