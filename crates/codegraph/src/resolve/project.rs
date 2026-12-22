//! Workspace layout derived from manifests, for any repository.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use windagent_protocol::v3::GraphLanguage;

use super::module::{self, Paths};
use crate::facts::FileFacts;
use crate::project::{
    CargoDependency, CargoManifest, Manifest, ManifestFacts, PyProject, TsConfig,
};

pub(super) fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(super) fn join_path(base: &str, rel: &str) -> String {
    let mut stack: Vec<&str> = if base.is_empty() {
        Vec::new()
    } else {
        base.split('/').filter(|s| !s.is_empty()).collect()
    };
    for segment in rel.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    stack.join("/")
}

fn extends_json(path: &str) -> String {
    if path.ends_with(".json") {
        path.to_string()
    } else {
        format!("{path}.json")
    }
}

fn is_under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.starts_with(&format!("{dir}/"))
}

/// Deepest directory in `map` that contains `path`; an exact path counts.
fn deepest_dir(map: &HashMap<String, usize>, path: &str) -> Option<usize> {
    let mut current = path;
    loop {
        if let Some(&index) = map.get(current) {
            return Some(index);
        }
        if current.is_empty() {
            return None;
        }
        current = dir_of(current);
    }
}

fn relative_to<'a>(path: &'a str, dir: &str) -> &'a str {
    if dir.is_empty() {
        path
    } else if path == dir {
        ""
    } else {
        path.strip_prefix(dir)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(path)
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let txt: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    fn matches(pat: &[&str], txt: &[&str]) -> bool {
        match pat.first() {
            None => txt.is_empty(),
            Some(&"**") => {
                if matches(&pat[1..], txt) {
                    return true;
                }
                !txt.is_empty() && matches(pat, &txt[1..])
            }
            Some(&"*") => !txt.is_empty() && matches(&pat[1..], &txt[1..]),
            Some(segment) => match txt.first() {
                Some(word) => *segment == *word && matches(&pat[1..], &txt[1..]),
                None => false,
            },
        }
    }
    matches(&pat, &txt)
}

// ---------------------------------------------------------------------------
// Cargo

#[derive(Debug, Clone)]
enum DepTarget {
    Local(usize),
    External,
}

#[derive(Debug, Clone)]
struct CrateInfo {
    dir: String,
    package_name: Option<String>,
    lib_name: Option<String>,
    lib_root: Option<String>,
    lib_base: String,
    bin_roots: HashMap<String, String>,
    deps: HashMap<String, DepTarget>,
}

#[derive(Debug, Clone)]
struct CargoEntry {
    dir: String,
    manifest: CargoManifest,
}

#[derive(Debug, Default)]
struct CargoIndex {
    crates: Vec<CrateInfo>,
    files: Vec<Option<usize>>,
    /// For each crate, the crates it may reach: itself, all direct
    /// dependencies, then only regular dependencies further on.
    allowed: Vec<HashSet<usize>>,
}

impl CargoIndex {
    fn new(files: &[Arc<FileFacts>], manifests: &[Arc<ManifestFacts>], paths: &Paths) -> Self {
        let mut entries = Vec::new();
        for manifest in manifests {
            if let Manifest::Cargo(cargo) = &manifest.kind {
                entries.push(CargoEntry {
                    dir: dir_of(&manifest.path).to_string(),
                    manifest: cargo.clone(),
                });
            }
        }
        let mut crates: Vec<CrateInfo> = Vec::new();
        let mut crate_manifest: Vec<CargoManifest> = Vec::new();
        let mut crate_by_dir: HashMap<String, usize> = HashMap::new();
        for entry in &entries {
            let manifest = &entry.manifest;
            let has_package = manifest.package_name.is_some();
            let has_lib = manifest.lib_name.is_some() || manifest.lib_path.is_some();
            let has_bin = !manifest.bin_paths.is_empty();
            if !has_package && !has_lib && !has_bin {
                continue;
            }
            let dir = entry.dir.clone();
            let declared_lib = manifest
                .lib_path
                .as_ref()
                .map(|lib_path| join_path(&dir, lib_path));
            let lib_candidate = declared_lib.clone().or_else(|| {
                let default = join_path(&dir, "src/lib.rs");
                paths.contains_key(&default).then_some(default)
            });
            let lib_root = lib_candidate.filter(|candidate| paths.contains_key(candidate));
            let lib_base = match &declared_lib {
                Some(path) => dir_of(path).to_string(),
                None => {
                    if manifest.package_name.is_some() || manifest.lib_name.is_some() {
                        join_path(&dir, "src")
                    } else {
                        String::new()
                    }
                }
            };
            let lib_name = manifest
                .lib_name
                .clone()
                .or_else(|| manifest.package_name.as_ref().map(|p| p.replace('-', "_")));
            let mut bin_roots: HashMap<String, String> = HashMap::new();
            let mut add_bin = |root: String| {
                if paths.contains_key(&root) {
                    bin_roots.insert(root.clone(), dir_of(&root).to_string());
                }
            };
            for bin_path in &manifest.bin_paths {
                add_bin(join_path(&dir, bin_path));
            }
            add_bin(join_path(&dir, "src/main.rs"));
            let bin_prefix = if dir.is_empty() {
                "src/bin/".to_string()
            } else {
                format!("{dir}/src/bin/")
            };
            for candidate in paths.keys() {
                if let Some(rest) = candidate.strip_prefix(&bin_prefix) {
                    let parts: Vec<&str> = rest.split('/').collect();
                    if (parts.len() == 1 && rest.ends_with(".rs"))
                        || (parts.len() == 2 && parts[1] == "main.rs")
                    {
                        add_bin(candidate.clone());
                    }
                }
            }
            let idx = crates.len();
            crate_by_dir.insert(dir.clone(), idx);
            crates.push(CrateInfo {
                dir,
                package_name: manifest.package_name.clone(),
                lib_name,
                lib_root,
                lib_base,
                bin_roots,
                deps: HashMap::new(),
            });
            crate_manifest.push(manifest.clone());
        }
        let mut package_crates: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, krate) in crates.iter().enumerate() {
            if let Some(name) = &krate.package_name {
                package_crates.entry(name.clone()).or_default().push(i);
            }
        }
        let workspace_entries: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                !entry.manifest.workspace_members.is_empty()
                    || !entry.manifest.workspace_dependencies.is_empty()
            })
            .map(|(i, _)| i)
            .collect();
        let mut crate_workspace: HashMap<usize, usize> = HashMap::new();
        for (ci, krate) in crates.iter().enumerate() {
            let mut best: Option<(usize, usize)> = None;
            for &ei in &workspace_entries {
                let entry = &entries[ei];
                if !is_under(&krate.dir, &entry.dir) {
                    continue;
                }
                let rel = relative_to(&krate.dir, &entry.dir);
                let listed = krate.dir == entry.dir
                    || entry.manifest.workspace_members.is_empty()
                    || entry
                        .manifest
                        .workspace_members
                        .iter()
                        .any(|pat| glob_match(pat, if rel.is_empty() { "." } else { rel }));
                if listed && best.is_none_or(|(_, depth)| entry.dir.len() > depth) {
                    best = Some((ei, entry.dir.len()));
                }
            }
            if let Some((ei, _)) = best {
                crate_workspace.insert(ci, ei);
            }
        }
        let resolve_dep = |ci: usize, dep: &CargoDependency| -> DepTarget {
            if let Some(path) = &dep.path {
                let dir = join_path(&crates[ci].dir, path);
                if let Some(&target) = crate_by_dir.get(&dir) {
                    return DepTarget::Local(target);
                }
                return DepTarget::External;
            }
            let workspace_entry = crate_workspace.get(&ci).map(|&ei| &entries[ei]);
            if dep.workspace
                && let Some(entry) = workspace_entry
                && let Some(ws_dep) = entry
                    .manifest
                    .workspace_dependencies
                    .iter()
                    .find(|d| d.name == dep.name)
            {
                if let Some(path) = &ws_dep.path {
                    let dir = join_path(&entry.dir, path);
                    if let Some(&target) = crate_by_dir.get(&dir) {
                        return DepTarget::Local(target);
                    }
                    return DepTarget::External;
                }
                if let Some(package) = &ws_dep.package
                    && let Some(target) = package_crates
                        .get(package)
                        .and_then(|list| list.first())
                        .copied()
                {
                    return DepTarget::Local(target);
                }
                return DepTarget::External;
            }
            if let Some(package) = &dep.package
                && let Some(target) = package_crates
                    .get(package)
                    .and_then(|list| list.first())
                    .copied()
            {
                return DepTarget::Local(target);
            }
            DepTarget::External
        };
        let resolve_deps = |ci: usize, list: &[CargoDependency]| -> HashMap<String, DepTarget> {
            let mut deps = HashMap::new();
            for dep in list {
                let target = resolve_dep(ci, dep);
                deps.insert(dep.name.replace('-', "_"), target);
            }
            deps
        };
        let all_deps: Vec<HashMap<String, DepTarget>> = (0..crates.len())
            .map(|ci| resolve_deps(ci, &crate_manifest[ci].dependencies))
            .collect();
        let normal_deps: Vec<HashMap<String, DepTarget>> = (0..crates.len())
            .map(|ci| resolve_deps(ci, &crate_manifest[ci].normal_dependencies))
            .collect();
        let mut allowed = Vec::with_capacity(crates.len());
        for (ci, direct) in all_deps.iter().enumerate() {
            let mut reachable = HashSet::new();
            reachable.insert(ci);
            let mut queue = VecDeque::new();
            for target in direct.values() {
                if let DepTarget::Local(target) = target
                    && reachable.insert(*target)
                {
                    queue.push_back(*target);
                }
            }
            while let Some(current) = queue.pop_front() {
                for target in normal_deps[current].values() {
                    if let DepTarget::Local(target) = target
                        && reachable.insert(*target)
                    {
                        queue.push_back(*target);
                    }
                }
            }
            allowed.push(reachable);
        }
        for (ci, deps) in all_deps.into_iter().enumerate() {
            crates[ci].deps = deps;
        }
        let mut file_crates = vec![None; files.len()];
        for (fi, file) in files.iter().enumerate() {
            let mut best: Option<(usize, usize)> = None;
            for (ci, krate) in crates.iter().enumerate() {
                if is_under(&file.path, &krate.dir)
                    && best.is_none_or(|(_, len)| krate.dir.len() > len)
                {
                    best = Some((ci, krate.dir.len()));
                }
            }
            file_crates[fi] = best.map(|(ci, _)| ci);
        }
        CargoIndex {
            crates,
            files: file_crates,
            allowed,
        }
    }

    /// Unknown ends keep the candidate; known crates only reach their closure.
    fn dependency_allows(
        &self,
        caller_file: Option<u32>,
        caller_path: &str,
        target_file: Option<u32>,
        target_path: &str,
    ) -> bool {
        let Some(caller) = self.crate_of_file(caller_file, caller_path) else {
            return true;
        };
        let Some(target) = self.crate_of_file(target_file, target_path) else {
            return true;
        };
        self.allowed
            .get(caller)
            .is_none_or(|allowed| allowed.contains(&target))
    }

    fn crate_of_file(&self, file_index: Option<u32>, path: &str) -> Option<usize> {
        if let Some(index) = file_index
            && let Some(Some(ci)) = self.files.get(index as usize)
        {
            return Some(*ci);
        }
        let mut best: Option<(usize, usize)> = None;
        for (ci, krate) in self.crates.iter().enumerate() {
            if is_under(path, &krate.dir) && best.is_none_or(|(_, len)| krate.dir.len() > len) {
                best = Some((ci, krate.dir.len()));
            }
        }
        best.map(|(ci, _)| ci)
    }

    fn crate_bases(&self, ci: usize, path: &str) -> Vec<String> {
        let krate = &self.crates[ci];
        let dir = &krate.dir;
        let rel = relative_to(path, dir);
        let mut bases = Vec::new();
        for kind in ["tests", "benches", "examples"] {
            if rel == kind || rel.starts_with(&format!("{kind}/")) {
                bases.push(join_path(dir, kind));
                return bases;
            }
        }
        if krate.bin_roots.contains_key(path) {
            bases.push(dir_of(path).to_string());
            return bases;
        }
        if let Some(rest) = rel.strip_prefix("src/bin/") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() >= 2 {
                bases.push(join_path(dir, &format!("src/bin/{}", parts[0])));
            }
            bases.push(join_path(dir, "src/bin"));
            bases.push(join_path(dir, "src"));
            return bases;
        }
        if !krate.lib_base.is_empty() && is_under(path, &krate.lib_base) {
            bases.push(krate.lib_base.clone());
            return bases;
        }
        if krate.lib_base.is_empty() {
            bases.push(String::new());
            return bases;
        }
        let fallback = module::rust_crate_bases(path);
        if fallback.is_empty() {
            vec![krate.lib_base.clone()]
        } else {
            fallback
        }
    }

    fn module_dir(&self, ci: Option<usize>, path: &str) -> Option<String> {
        let parent = dir_of(path).to_string();
        let file = base_name(path);
        if matches!(file, "lib.rs" | "main.rs" | "mod.rs" | "build.rs") {
            return Some(parent);
        }
        if let Some(ci) = ci {
            let rel = relative_to(path, &self.crates[ci].dir);
            if (rel == "tests"
                || rel.starts_with("tests/")
                || rel == "benches"
                || rel.starts_with("benches/")
                || rel == "examples"
                || rel.starts_with("examples/"))
                && file != "common.rs"
            {
                return Some(parent);
            }
        }
        let parent_name = parent.rsplit('/').next().unwrap_or(&parent);
        if matches!(parent_name, "tests" | "benches" | "examples" | "bin") && file != "common.rs" {
            return Some(parent);
        }
        let stem = file.strip_suffix(".rs")?;
        if parent.is_empty() {
            Some(stem.to_string())
        } else {
            Some(format!("{parent}/{stem}"))
        }
    }

    fn root_base(&self, ci: Option<usize>, path: &str) -> String {
        if let Some(ci) = ci {
            let bases = self.crate_bases(ci, path);
            if let Some(base) = bases.last()
                && (!base.is_empty() || self.crates[ci].dir.is_empty())
            {
                return base.clone();
            }
            return self.crates[ci].dir.clone();
        }
        module::rust_src_root(path).unwrap_or_default()
    }

    fn rust_probe_module(
        &self,
        paths: &Paths,
        ci: Option<usize>,
        path: &str,
        module: &str,
    ) -> Option<u32> {
        let segs: Vec<&str> = module
            .split("::")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let first = *segs.first()?;
        match first {
            "crate" => {
                if let Some(ci) = ci {
                    self.crate_bases(ci, path)
                        .iter()
                        .find_map(|base| module::rust_probe(paths, base, &segs[1..]))
                } else {
                    module::rust_crate_bases(path)
                        .iter()
                        .find_map(|base| module::rust_probe(paths, base, &segs[1..]))
                }
            }
            "self" => {
                let dir = self.module_dir(ci, path)?;
                module::rust_probe(paths, &dir, &segs[1..])
            }
            "super" => {
                let mut dir = self.module_dir(ci, path)?;
                let root = self.root_base(ci, path);
                let mut index = 0;
                while index < segs.len() && segs[index] == "super" {
                    if dir.len() <= root.len() {
                        return None;
                    }
                    dir = dir_of(&dir).to_string();
                    index += 1;
                }
                if !dir.starts_with(&root) && !root.is_empty() {
                    return None;
                }
                module::rust_probe(paths, &dir, &segs[index..])
            }
            name => {
                if let Some(ci) = ci {
                    let krate = &self.crates[ci];
                    if let Some(dep) = krate.deps.get(name) {
                        return match dep {
                            DepTarget::Local(target) => {
                                self.resolve_in_crate(paths, *target, &segs[1..])
                            }
                            DepTarget::External => None,
                        };
                    }
                    let lib_idents = [
                        krate.lib_name.clone(),
                        krate.package_name.as_ref().map(|p| p.replace('-', "_")),
                    ];
                    if lib_idents.iter().flatten().any(|ident| ident == name) {
                        return self.resolve_in_crate(paths, ci, &segs[1..]);
                    }
                }
                let dir = self.module_dir(ci, path)?;
                if let Some(found) = module::rust_probe(paths, &dir, &segs) {
                    return Some(found);
                }
                let bases: Vec<String> = match ci {
                    Some(ci) => self.crate_bases(ci, path),
                    None => module::rust_crate_bases(path),
                };
                for base in bases {
                    if base != dir
                        && let Some(found) = module::rust_probe(paths, &base, &segs)
                    {
                        return Some(found);
                    }
                }
                None
            }
        }
    }

    fn resolve_in_crate(&self, paths: &Paths, ci: usize, rest: &[&str]) -> Option<u32> {
        let krate = &self.crates[ci];
        let lib_root = krate.lib_root.as_ref()?;
        if rest.is_empty() {
            return paths.get(lib_root).copied();
        }
        module::rust_probe(paths, &krate.lib_base, rest)
    }

    fn rust_super_test(
        &self,
        paths: &Paths,
        ci: Option<usize>,
        path: &str,
        module: &str,
    ) -> Option<u32> {
        let segs: Vec<&str> = module
            .split("::")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if segs.first() != Some(&"super") {
            return None;
        }
        let root = self.root_base(ci, path);
        let mut dir = self.module_dir(ci, path)?;
        let mut index = 1;
        while index < segs.len() && segs[index] == "super" {
            if dir.len() <= root.len() {
                return None;
            }
            dir = dir_of(&dir).to_string();
            index += 1;
        }
        if !root.is_empty() && !dir.starts_with(&root) {
            return None;
        }
        if segs[index..].is_empty() {
            return paths
                .get(path)
                .copied()
                .or_else(|| module::rust_probe(paths, &dir, &[]));
        }
        module::rust_probe(paths, &dir, &segs[index..])
    }

    fn crate_key(&self, ci: usize, path: &str) -> String {
        let krate = &self.crates[ci];
        let rel = relative_to(path, &krate.dir);
        let is_test_target = rel == "tests"
            || rel.starts_with("tests/")
            || rel == "benches"
            || rel.starts_with("benches/")
            || rel == "examples"
            || rel.starts_with("examples/");
        if is_test_target {
            format!("cargo:{}:tests", krate.dir)
        } else {
            format!("cargo:{}", krate.dir)
        }
    }
}

// ---------------------------------------------------------------------------
// TypeScript / JavaScript

#[derive(Debug, Clone)]
struct TsConfigEntry {
    path: String,
    dir: String,
    raw: TsConfig,
}

#[derive(Debug, Clone, Default)]
struct EffectiveTs {
    base_dir: Option<String>,
    paths: Vec<(String, Vec<String>)>,
    paths_base: String,
}

#[derive(Debug, Clone)]
struct WebPackage {
    dir: String,
    main: Option<String>,
    module: Option<String>,
    types: Option<String>,
    exports: Vec<(String, String)>,
    ui: bool,
    dependencies: Vec<String>,
}

#[derive(Debug, Default)]
struct WebIndex {
    packages: Vec<WebPackage>,
    by_name: HashMap<String, Vec<usize>>,
    configs: Vec<TsConfigEntry>,
    /// First package/config seen in each directory, as before when scanning.
    packages_by_dir: HashMap<String, usize>,
    configs_by_dir: HashMap<String, usize>,
    /// The deepest package with a name around each file. A nameless
    /// `package.json` only sets options for its folder.
    package_files: Vec<Option<usize>>,
    effective_cache: RefCell<HashMap<usize, EffectiveTs>>,
    /// For each package, the local packages it depends on transitively.
    allowed: Vec<HashSet<usize>>,
}

impl WebIndex {
    fn new(files: &[Arc<FileFacts>], manifests: &[Arc<ManifestFacts>], _paths: &Paths) -> Self {
        let mut packages = Vec::new();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut configs = Vec::new();
        let mut packages_by_dir: HashMap<String, usize> = HashMap::new();
        let mut configs_by_dir: HashMap<String, usize> = HashMap::new();
        for manifest in manifests {
            match &manifest.kind {
                Manifest::PackageJson(pkg) => {
                    let dir = dir_of(&manifest.path).to_string();
                    let ui = pkg.dependencies.iter().any(|dep| {
                        dep == "react"
                            || dep.starts_with("react-")
                            || dep == "vue"
                            || dep.starts_with("@vue/")
                            || dep == "svelte"
                            || dep.starts_with("svelte/")
                            || dep == "preact"
                    });
                    let idx = packages.len();
                    packages_by_dir.entry(dir.clone()).or_insert(idx);
                    if let Some(name) = &pkg.name {
                        by_name.entry(name.clone()).or_default().push(idx);
                    }
                    packages.push(WebPackage {
                        dir,
                        main: pkg.main.clone(),
                        module: pkg.module.clone(),
                        types: pkg.types.clone(),
                        exports: pkg.exports.clone(),
                        ui,
                        dependencies: pkg.dependencies.clone(),
                    });
                }
                Manifest::TsConfig(config) => {
                    let dir = dir_of(&manifest.path).to_string();
                    let idx = configs.len();
                    configs_by_dir.entry(dir.clone()).or_insert(idx);
                    configs.push(TsConfigEntry {
                        path: manifest.path.clone(),
                        dir,
                        raw: config.clone(),
                    });
                }
                _ => {}
            }
        }
        // A package is UI when it contains a .tsx/.jsx source file.
        let mut ui_dirs: HashSet<usize> = HashSet::new();
        for file in files {
            if !file.path.ends_with(".tsx") && !file.path.ends_with(".jsx") {
                continue;
            }
            let mut best: Option<(usize, usize)> = None;
            for (i, pkg) in packages.iter().enumerate() {
                if is_under(&file.path, &pkg.dir) && best.is_none_or(|(_, len)| pkg.dir.len() > len)
                {
                    best = Some((i, pkg.dir.len()));
                }
            }
            if let Some((i, _)) = best {
                ui_dirs.insert(i);
            }
        }
        for i in ui_dirs {
            packages[i].ui = true;
        }
        let mut allowed = Vec::with_capacity(packages.len());
        for start in 0..packages.len() {
            let mut reachable = HashSet::new();
            reachable.insert(start);
            let mut queue = VecDeque::new();
            queue.push_back(start);
            while let Some(current) = queue.pop_front() {
                for dependency in &packages[current].dependencies {
                    if let Some(list) = by_name.get(dependency) {
                        for &target in list {
                            if reachable.insert(target) {
                                queue.push_back(target);
                            }
                        }
                    }
                }
            }
            allowed.push(reachable);
        }
        let mut named_by_dir: HashMap<String, usize> = HashMap::new();
        for &index in by_name.values().flatten() {
            let first = named_by_dir
                .entry(packages[index].dir.clone())
                .or_insert(index);
            *first = (*first).min(index);
        }
        let package_files = files
            .iter()
            .map(|file| deepest_dir(&named_by_dir, &file.path))
            .collect();
        WebIndex {
            packages,
            by_name,
            configs,
            packages_by_dir,
            configs_by_dir,
            package_files,
            effective_cache: RefCell::new(HashMap::new()),
            allowed,
        }
    }

    fn dependency_allows(&self, caller: Option<usize>, target: Option<usize>) -> bool {
        let (Some(caller), Some(target)) = (caller, target) else {
            return true;
        };
        self.allowed
            .get(caller)
            .is_none_or(|allowed| allowed.contains(&target))
    }

    fn package_for(&self, path: &str) -> Option<usize> {
        deepest_dir(&self.packages_by_dir, path)
    }

    fn package_for_file(&self, file: u32) -> Option<usize> {
        self.package_files.get(file as usize).copied().flatten()
    }

    fn resolve_extends(&self, index: usize, visited: &mut HashSet<usize>) -> EffectiveTs {
        if !visited.insert(index) {
            return EffectiveTs::default();
        }
        let entry = &self.configs[index];
        let mut effective = EffectiveTs::default();
        if let Some(extends) = &entry.raw.extends
            && (extends.starts_with('.') || extends.starts_with('/'))
        {
            let base = if let Some(rest) = extends.strip_prefix('/') {
                join_path("", rest)
            } else {
                join_path(&entry.dir, extends)
            };
            let parent_path = if base.ends_with(".json") {
                base
            } else {
                extends_json(&base)
            };
            if let Some(parent) = self
                .configs
                .iter()
                .position(|config| config.path == parent_path)
                .or_else(|| {
                    let dir = dir_of(&parent_path);
                    self.configs.iter().position(|config| {
                        config.dir == dir && base_name(&config.path) == base_name(&parent_path)
                    })
                })
            {
                effective = self.resolve_extends(parent, visited);
            }
        }
        if let Some(base) = &entry.raw.base_url {
            effective.base_dir = Some(join_path(&entry.dir, base));
        }
        if !entry.raw.paths.is_empty() {
            effective.paths_base = effective
                .base_dir
                .clone()
                .unwrap_or_else(|| entry.dir.clone());
            effective.paths = entry.raw.paths.clone();
        }
        if !effective.paths.is_empty()
            && effective.base_dir.is_some()
            && effective.paths_base.is_empty()
        {
            effective.paths_base = effective.base_dir.clone().unwrap_or_default();
        }
        visited.remove(&index);
        effective
    }

    fn nearest_config_by_path(&self, path: &str) -> Option<(usize, EffectiveTs)> {
        let index = deepest_dir(&self.configs_by_dir, path)?;
        if let Some(effective) = self.effective_cache.borrow().get(&index) {
            return Some((index, effective.clone()));
        }
        let mut visited = HashSet::new();
        let effective = self.resolve_extends(index, &mut visited);
        self.effective_cache
            .borrow_mut()
            .insert(index, effective.clone());
        Some((index, effective))
    }

    fn match_pattern(pattern: &str, spec: &str) -> Option<String> {
        if let Some((prefix, suffix)) = pattern.split_once('*') {
            if spec.len() >= prefix.len() + suffix.len()
                && spec.starts_with(prefix)
                && spec.ends_with(suffix)
            {
                return Some(spec[prefix.len()..spec.len() - suffix.len()].to_string());
            }
            None
        } else if pattern == spec {
            Some(String::new())
        } else {
            None
        }
    }

    fn resolve_target(
        &self,
        paths: &Paths,
        package_dir: &str,
        target: &str,
        capture: &str,
    ) -> Option<u32> {
        let target = target.replace('*', capture);
        let target = target.trim_start_matches("./");
        if target.ends_with(".d.ts") || target.ends_with(".d.mts") || target.ends_with(".d.cts") {
            return None;
        }
        let mut candidates: Vec<String> = Vec::new();
        let rewritten = target
            .strip_prefix("dist/")
            .map(|rest| format!("src/{rest}"))
            .or_else(|| {
                target
                    .find("/dist/")
                    .map(|pos| format!("{}/src/{}", &target[..pos], &target[pos + 6..]))
            });
        if let Some(rewritten) = rewritten {
            candidates.push(join_path(package_dir, &rewritten));
        }
        candidates.push(join_path(package_dir, target));
        for candidate in candidates {
            if let Some(found) = module::ts_probe(paths, &candidate) {
                return Some(found);
            }
        }
        None
    }

    fn resolve_package(&self, paths: &Paths, pkg_index: usize, subpath: &str) -> Option<u32> {
        let pkg = &self.packages[pkg_index];
        let key = if subpath.is_empty() {
            ".".to_string()
        } else {
            format!("./{subpath}")
        };
        let mut matched: Vec<(String, String)> = Vec::new();
        for (export_key, target) in &pkg.exports {
            if export_key == &key {
                matched.push((String::new(), target.clone()));
            } else if let Some(capture) = Self::match_pattern(export_key, &key) {
                matched.push((capture, target.clone()));
            }
        }
        for (capture, target) in matched {
            if let Some(found) = self.resolve_target(paths, &pkg.dir, &target, &capture) {
                return Some(found);
            }
        }
        if subpath.is_empty() {
            for field in [&pkg.module, &pkg.main, &pkg.types] {
                if let Some(target) = field
                    && let Some(found) = self.resolve_target(paths, &pkg.dir, target, "")
                {
                    return Some(found);
                }
            }
            for candidate in [
                join_path(&pkg.dir, "src/index"),
                join_path(&pkg.dir, "index"),
            ] {
                if let Some(found) = module::ts_probe(paths, &candidate) {
                    return Some(found);
                }
            }
        } else {
            for candidate in [
                join_path(&pkg.dir, &format!("src/{subpath}")),
                join_path(&pkg.dir, subpath),
            ] {
                if let Some(found) = module::ts_probe(paths, &candidate) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn split_package_specifier(spec: &str) -> (&str, &str) {
        let mut parts = spec.splitn(3, '/');
        let first = parts.next().unwrap_or("");
        if first.starts_with('@') {
            match parts.next() {
                Some(second) => {
                    let rest = parts.next().unwrap_or("");
                    let prefix_len = first.len() + 1 + second.len();
                    (&spec[..prefix_len], rest)
                }
                None => (spec, ""),
            }
        } else {
            let rest = parts.next().unwrap_or("");
            (first, rest)
        }
    }

    fn resolve(&self, paths: &Paths, cur: &str, spec: &str) -> Option<u32> {
        if spec.starts_with('.') {
            return module::ts_module_file(paths, cur, spec);
        }
        if spec.starts_with('/') {
            return None;
        }
        if let Some((_, effective)) = self.nearest_config_by_path(cur) {
            let mut best: Option<(usize, String, Vec<String>)> = None;
            for (pattern, targets) in &effective.paths {
                if let Some(capture) = Self::match_pattern(pattern, spec) {
                    let specificity = pattern.split('*').next().map(str::len).unwrap_or(0);
                    if best
                        .as_ref()
                        .is_none_or(|(score, _, _)| specificity > *score)
                    {
                        best = Some((specificity, capture, targets.clone()));
                    }
                }
            }
            if let Some((_, capture, targets)) = best {
                for target in targets {
                    let substituted = target.replace('*', &capture);
                    let candidate = join_path(&effective.paths_base, &substituted);
                    if let Some(found) = module::ts_probe(paths, &candidate) {
                        return Some(found);
                    }
                }
            }
            if let Some(base) = &effective.base_dir {
                let candidate = join_path(base, spec);
                if let Some(found) = module::ts_probe(paths, &candidate) {
                    return Some(found);
                }
            }
        }
        let (package_name, subpath) = Self::split_package_specifier(spec);
        if let Some(list) = self.by_name.get(package_name) {
            for &pkg_index in list {
                if let Some(found) = self.resolve_package(paths, pkg_index, subpath) {
                    return Some(found);
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Python

#[derive(Debug, Clone)]
struct PyProjectEntry {
    dir: String,
    manifest: PyProject,
}

#[derive(Debug, Default)]
struct PythonIndex {
    projects: Vec<PyProjectEntry>,
}

impl PythonIndex {
    fn new(manifests: &[Arc<ManifestFacts>], paths: &Paths) -> Self {
        let mut projects = Vec::new();
        for manifest in manifests {
            if let Manifest::PyProject(py) = &manifest.kind {
                let dir = dir_of(&manifest.path).to_string();
                let mut manifest = py.clone();
                if !manifest.src_layout && manifest.package_dirs.is_empty() {
                    let candidates: Vec<String> = manifest
                        .name
                        .as_ref()
                        .map(|name| vec![name.replace('-', "_")])
                        .unwrap_or_default()
                        .into_iter()
                        .chain(manifest.packages.iter().cloned())
                        .collect();
                    let src_root = join_path(&dir, "src");
                    for package in candidates {
                        let prefix = if src_root.is_empty() {
                            format!("{package}/")
                        } else {
                            format!("{src_root}/{package}/")
                        };
                        if paths.keys().any(|path| path.starts_with(&prefix)) {
                            manifest.src_layout = true;
                            break;
                        }
                    }
                }
                projects.push(PyProjectEntry { dir, manifest });
            }
        }
        projects.sort_by_key(|project| std::cmp::Reverse(project.dir.len()));
        PythonIndex { projects }
    }

    fn extra_roots(&self, cur: &str) -> Vec<String> {
        let mut roots = Vec::new();
        for project in &self.projects {
            if !is_under(cur, &project.dir) {
                continue;
            }
            let mut push_root = |root: String| {
                if !roots.contains(&root) {
                    roots.push(root);
                }
            };
            for dir in &project.manifest.package_dirs {
                if dir.is_empty() || dir == "." {
                    push_root(project.dir.clone());
                } else {
                    push_root(join_path(&project.dir, dir));
                }
            }
            if project.manifest.src_layout
                || project
                    .manifest
                    .package_dirs
                    .iter()
                    .any(|d| d == "src" || d.ends_with("/src"))
            {
                push_root(join_path(&project.dir, "src"));
            }
            for package in &project.manifest.packages {
                if let Some((parent, _)) = package.rsplit_once('/') {
                    push_root(join_path(&project.dir, parent));
                }
            }
        }
        roots
    }

    fn resolve(
        &self,
        paths: &Paths,
        cur: &str,
        module: &str,
        existing: &dyn Fn(&Paths, &str, &str) -> Option<u32>,
    ) -> Option<u32> {
        if module.starts_with('.') {
            return existing(paths, cur, module);
        }
        if let Some(found) = existing(paths, cur, module) {
            return Some(found);
        }
        let segs: Vec<&str> = module.split('.').filter(|s| !s.is_empty()).collect();
        for root in self.extra_roots(cur) {
            let base: Vec<&str> = root.split('/').filter(|s| !s.is_empty()).collect();
            if let Some(found) = module::python_probe(paths, &base, &segs) {
                return Some(found);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Public workspace index

pub(crate) struct ProjectIndex {
    cargo: CargoIndex,
    web: WebIndex,
    python: PythonIndex,
}

impl ProjectIndex {
    pub(crate) fn new(
        files: &[Arc<FileFacts>],
        manifests: &[Arc<ManifestFacts>],
        paths: &Paths,
    ) -> Self {
        ProjectIndex {
            cargo: CargoIndex::new(files, manifests, paths),
            web: WebIndex::new(files, manifests, paths),
            python: PythonIndex::new(manifests, paths),
        }
    }

    pub(crate) fn module_file(
        &self,
        paths: &Paths,
        cur_file: Option<u32>,
        cur: &str,
        language: GraphLanguage,
        module: &str,
    ) -> Option<u32> {
        match language {
            GraphLanguage::Rust => {
                let ci = self.cargo.crate_of_file(cur_file, cur);
                self.cargo.rust_probe_module(paths, ci, cur, module)
            }
            GraphLanguage::Typescript | GraphLanguage::Tsx | GraphLanguage::Javascript => {
                self.web.resolve(paths, cur, module)
            }
            GraphLanguage::Python => {
                self.python
                    .resolve(paths, cur, module, &module::python_module_file)
            }
        }
    }

    pub(crate) fn module_file_super_test(
        &self,
        paths: &Paths,
        cur_file: Option<u32>,
        cur: &str,
        module: &str,
    ) -> Option<u32> {
        let ci = self.cargo.crate_of_file(cur_file, cur);
        self.cargo.rust_super_test(paths, ci, cur, module)
    }

    pub(crate) fn rust_crate_key(&self, cur_file: Option<u32>, path: &str) -> Option<String> {
        if let Some(ci) = self.cargo.crate_of_file(cur_file, path) {
            return Some(self.cargo.crate_key(ci, path));
        }
        module::rust_src_root(path).map(|root| format!("layout:{root}"))
    }

    pub(crate) fn rust_dep_external(&self, cur_file: Option<u32>, path: &str, name: &str) -> bool {
        self.cargo.crate_of_file(cur_file, path).is_some_and(|ci| {
            matches!(
                self.cargo.crates[ci].deps.get(name),
                Some(DepTarget::External)
            )
        })
    }

    pub(crate) fn rust_dependency_allows(
        &self,
        cur_file: Option<u32>,
        cur_path: &str,
        target_file: Option<u32>,
        target_path: &str,
    ) -> bool {
        self.cargo
            .dependency_allows(cur_file, cur_path, target_file, target_path)
    }

    pub(crate) fn package_dependency_allows(&self, cur_file: u32, target_file: u32) -> bool {
        self.web.dependency_allows(
            self.web.package_for_file(cur_file),
            self.web.package_for_file(target_file),
        )
    }

    pub(crate) fn package_ui(&self, path: &str) -> bool {
        self.web
            .package_for(path)
            .is_some_and(|index| self.web.packages[index].ui)
    }
}
