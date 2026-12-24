//! Module specifiers as written in imports to workspace files.

use std::collections::HashMap;

/// Maps a workspace-relative path to its index in the sorted file list.
pub(crate) type Paths = HashMap<String, u32>;

pub(super) fn probe(paths: &Paths, candidate: &str) -> Option<u32> {
    paths.get(candidate).copied()
}

fn split_dir(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

pub(super) fn rust_src_root(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    if let Some(pos) = parts.iter().position(|s| *s == "src") {
        return Some(parts[..=pos].join("/"));
    }
    for dir in ["tests", "benches", "examples"] {
        if let Some(pos) = parts.iter().position(|s| *s == dir) {
            return Some(parts[..=pos].join("/"));
        }
    }
    let file = parts.last().copied().unwrap_or("");
    if file == "build.rs" {
        return Some(parts[..parts.len().saturating_sub(1)].join("/"));
    }
    None
}

/// Directories a `crate::` path can start from, most specific first.
pub(super) fn rust_crate_bases(path: &str) -> Vec<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut bases = Vec::new();
    if let Some(pos) = parts.iter().position(|s| *s == "src") {
        let after = &parts[pos + 1..];
        if after.first() == Some(&"bin") {
            if after.len() >= 4 {
                bases.push(parts[..=pos + 2].join("/"));
            }
            bases.push(parts[..=pos + 1].join("/"));
        }
        bases.push(parts[..=pos].join("/"));
        return bases;
    }
    for dir in ["tests", "benches", "examples"] {
        if let Some(pos) = parts.iter().position(|s| *s == dir) {
            bases.push(parts[..=pos].join("/"));
            return bases;
        }
    }
    let file = parts.last().copied().unwrap_or("");
    if file == "build.rs" {
        bases.push(parts[..parts.len().saturating_sub(1)].join("/"));
    }
    bases
}

pub(super) fn rust_probe(paths: &Paths, base: &str, rest: &[&str]) -> Option<u32> {
    if rest.is_empty() {
        if !base.is_empty()
            && let Some(found) = probe(paths, &format!("{base}.rs"))
        {
            return Some(found);
        }
        for leaf in ["mod.rs", "lib.rs", "main.rs"] {
            let prefix = if base.is_empty() { "" } else { base };
            let candidate = if prefix.is_empty() {
                leaf.to_string()
            } else {
                format!("{prefix}/{leaf}")
            };
            if let Some(found) = probe(paths, &candidate) {
                return Some(found);
            }
        }
        return None;
    }
    let joined = rest.join("/");
    if base.is_empty() {
        probe(paths, &format!("{joined}.rs")).or_else(|| probe(paths, &format!("{joined}/mod.rs")))
    } else {
        probe(paths, &format!("{base}/{joined}.rs"))
            .or_else(|| probe(paths, &format!("{base}/{joined}/mod.rs")))
    }
}

const TS_EXTENSIONS: [&str; 8] = ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"];

pub(super) fn ts_probe(paths: &Paths, base: &str) -> Option<u32> {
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

pub(super) fn ts_module_file(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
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

pub(super) fn python_probe(paths: &Paths, base: &[&str], segs: &[&str]) -> Option<u32> {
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

pub(super) fn python_module_file(paths: &Paths, cur: &str, module: &str) -> Option<u32> {
    let dots = module.chars().take_while(|c| *c == '.').count();
    let rest = &module[dots..];
    let segs: Vec<&str> = rest.split('.').filter(|s| !s.is_empty()).collect();
    let cur_dir: Vec<&str> = cur
        .rsplit_once('/')
        .map(|(dir, _)| split_dir(dir))
        .unwrap_or_default();
    if dots > 0 {
        let mut base = cur_dir;
        for _ in 0..(dots - 1) {
            if base.is_empty() {
                return None;
            }
            base.pop();
        }
        return python_probe(paths, &base, &segs);
    }
    // Scripts import siblings first, then a parent package, then the repo root.
    if let Some(found) = python_probe(paths, &cur_dir, &segs) {
        return Some(found);
    }
    for depth in (1..cur_dir.len()).rev() {
        let base = &cur_dir[..depth];
        let init = format!("{}/__init__.py", base.join("/"));
        if paths.contains_key(&init)
            && let Some(found) = python_probe(paths, base, &segs)
        {
            return Some(found);
        }
    }
    python_probe(paths, &[], &segs)
}
