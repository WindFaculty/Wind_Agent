//! Module specifiers as written in imports to workspace files.

use std::collections::HashMap;

use windagent_protocol::v3::GraphLanguage;

/// Maps a workspace-relative path to its index in the sorted file list.
pub(super) type Paths = HashMap<String, u32>;

fn probe(paths: &Paths, candidate: &str) -> Option<u32> {
    paths.get(candidate).copied()
}

/// File that defines `module` for a file at `cur` in the same workspace.
pub(super) fn module_file(
    paths: &Paths,
    cur: &str,
    language: GraphLanguage,
    module: &str,
) -> Option<u32> {
    match language {
        GraphLanguage::Rust => rust_module_file(paths, cur, module),
        GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript => {
            ts_module_file(paths, cur, module)
        }
        GraphLanguage::Python => python_module_file(paths, cur, module),
    }
}

fn parent_dir(path: &str) -> Option<&str> {
    let (parent, _) = path.rsplit_once('/')?;
    Some(parent)
}

fn split_dir(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

/// Directory prefix through the crate's `src`, e.g. `crates/x/src`.
pub(super) fn rust_src_root(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let pos = parts.iter().position(|s| *s == "src")?;
    Some(parts[..=pos].join("/"))
}

/// Directory that represents the module of a Rust file.
fn rust_module_dir(path: &str) -> Option<String> {
    let root = rust_src_root(path)?;
    let parent = parent_dir(path)?;
    let file = path.rsplit('/').next()?;
    if file == "lib.rs" || file == "main.rs" || file == "mod.rs" {
        return Some(parent.to_string());
    }
    let stem = file.strip_suffix(".rs")?;
    if parent == root {
        Some(format!("{root}/{stem}"))
    } else {
        Some(format!("{parent}/{stem}"))
    }
}

fn rust_probe(paths: &Paths, base: &str, rest: &[&str]) -> Option<u32> {
    if rest.is_empty() {
        if let Some(found) = probe(paths, &format!("{base}.rs")) {
            return Some(found);
        }
        for leaf in ["mod.rs", "lib.rs", "main.rs"] {
            if let Some(found) = probe(paths, &format!("{base}/{leaf}")) {
                return Some(found);
            }
        }
        return None;
    }
    let joined = rest.join("/");
    probe(paths, &format!("{base}/{joined}.rs"))
        .or_else(|| probe(paths, &format!("{base}/{joined}/mod.rs")))
}

fn rust_module_file(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
    let segs: Vec<&str> = module
        .split("::")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let first = *segs.first()?;
    let root = rust_src_root(cur)?;
    match first {
        "crate" => rust_probe(paths, &root, &segs[1..]),
        "self" => {
            let dir = rust_module_dir(cur)?;
            rust_probe(paths, &dir, &segs[1..])
        }
        "super" => {
            let mut dir = rust_module_dir(cur)?;
            let mut index = 0;
            while index < segs.len() && segs[index] == "super" {
                if dir.len() <= root.len() {
                    return None;
                }
                dir = parent_dir(&dir)?.to_string();
                index += 1;
            }
            if !dir.starts_with(&root) {
                return None;
            }
            rust_probe(paths, &dir, &segs[index..])
        }
        name if name.starts_with("windagent_") => {
            let suffix = &name["windagent_".len()..];
            let hyphen = format!("crates/{}/src", suffix.replace('_', "-"));
            let plain = format!("crates/{suffix}/src");
            rust_probe(paths, &hyphen, &segs[1..]).or_else(|| rust_probe(paths, &plain, &segs[1..]))
        }
        _ => None,
    }
}

const TS_EXTENSIONS: [&str; 8] = ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"];

fn ts_probe(paths: &Paths, base: &str) -> Option<u32> {
    if base.is_empty() {
        return None;
    }
    if let Some((stem, ext)) = base.rsplit_once('.')
        && !stem.is_empty()
        && TS_EXTENSIONS.contains(&ext)
    {
        if let Some(found) = probe(paths, base) {
            return Some(found);
        }
        if matches!(ext, "js" | "jsx" | "mjs" | "cjs") {
            for alt in ["ts", "tsx", "mts", "cts"] {
                let candidate = format!("{stem}.{alt}");
                if let Some(found) = probe(paths, &candidate) {
                    return Some(found);
                }
            }
        }
    }
    for ext in TS_EXTENSIONS {
        let candidate = format!("{base}.{ext}");
        if let Some(found) = probe(paths, &candidate) {
            return Some(found);
        }
    }
    for ext in TS_EXTENSIONS {
        let candidate = format!("{base}/index.{ext}");
        if let Some(found) = probe(paths, &candidate) {
            return Some(found);
        }
    }
    None
}

fn ts_module_file(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
    if !module.starts_with('.') {
        return None;
    }
    let mut stack: Vec<&str> = cur
        .rsplit_once('/')
        .map(|(dir, _)| split_dir(dir))
        .unwrap_or_default();
    for segment in module.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            other => stack.push(other),
        }
    }
    ts_probe(paths, &stack.join("/"))
}

/// `super::` written inside an inline `#[cfg(test)] mod tests` block: the
/// first `super` is the file's own module, i.e. the file itself.
pub(super) fn module_file_super_test(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
    let segs: Vec<&str> = module
        .split("::")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if segs.first() != Some(&"super") {
        return None;
    }
    let root = rust_src_root(cur)?;
    let mut dir = rust_module_dir(cur)?;
    let mut index = 1;
    while index < segs.len() && segs[index] == "super" {
        if dir.len() <= root.len() {
            return None;
        }
        dir = parent_dir(&dir)?.to_string();
        index += 1;
    }
    if !dir.starts_with(&root) {
        return None;
    }
    if segs[index..].is_empty() {
        return probe(paths, cur).or_else(|| rust_probe(paths, &dir, &[]));
    }
    rust_probe(paths, &dir, &segs[index..])
}

/// `mod foo;` then `foo::bar()`: resolve `foo` as a submodule of the current
/// file's module or as a module of the same crate.
pub(super) fn rust_relative_module_file(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
    let first = module.split("::").next()?;
    if matches!(first, "crate" | "self" | "super") || first.starts_with("windagent_") {
        return None;
    }
    rust_module_file(paths, cur, &format!("self::{module}"))
        .or_else(|| rust_module_file(paths, cur, &format!("crate::{module}")))
}

fn python_probe(paths: &Paths, base: &[&str], segs: &[&str]) -> Option<u32> {
    let mut all: Vec<&str> = base.to_vec();
    all.extend_from_slice(segs);
    if all.is_empty() {
        return None;
    }
    let joined = all.join("/");
    probe(paths, &format!("{joined}.py"))
        .or_else(|| probe(paths, &format!("{joined}/__init__.py")))
        .or_else(|| probe(paths, &format!("{joined}.pyi")))
}

fn python_module_file(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
    let dots = module.chars().take_while(|c| *c == '.').count();
    let rest = &module[dots..];
    let segs: Vec<&str> = rest.split('.').filter(|s| !s.is_empty()).collect();
    if dots > 0 {
        let mut base: Vec<&str> = cur
            .rsplit_once('/')
            .map(|(dir, _)| split_dir(dir))
            .unwrap_or_default();
        for _ in 0..(dots - 1) {
            if base.is_empty() {
                return None;
            }
            base.pop();
        }
        return python_probe(paths, &base, &segs);
    }
    python_probe(paths, &[], &segs)
}
