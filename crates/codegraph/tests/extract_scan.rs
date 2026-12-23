use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windagent_codegraph::extract::{extract, language_of};
use windagent_protocol::v3::GraphLanguage;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".tools",
    "dist",
    ".winddoc",
    ".next",
    "coverage",
    ".cache",
];

fn collect_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_ref()) {
                    continue;
                }
                stack.push(path);
            } else if let Ok(rel) = path.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if language_of(&rel).is_some() {
                    out.push((rel, path));
                }
            }
        }
    }
    out.sort();
    out
}

#[test]
#[ignore = "scans a whole repository; set CODEGRAPH_REPO to its root"]
fn whole_repo_scan_reports_time_and_totals() {
    let Ok(root) = std::env::var("CODEGRAPH_REPO") else {
        eprintln!("CODEGRAPH_REPO not set; skipping repository scan");
        return;
    };
    let root = PathBuf::from(root);
    assert!(root.is_dir(), "CODEGRAPH_REPO is not a directory: {root:?}");
    let files = collect_files(&root);

    let mut per_lang: std::collections::BTreeMap<String, (usize, usize, usize, usize)> =
        std::collections::BTreeMap::new();
    let mut total_symbols = 0usize;
    let mut total_calls = 0usize;
    let mut total_partial = 0usize;
    let mut total_bytes = 0usize;
    let mut message: Option<String> = None;

    let started = Instant::now();
    for (rel, path) in &files {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                message = Some(format!("read {rel}: {err}"));
                continue;
            }
        };
        total_bytes += bytes.len();
        let text = String::from_utf8_lossy(&bytes);
        let Some(language) = language_of(rel) else {
            continue;
        };
        let facts = extract(rel, language, &text);
        total_symbols += facts.symbols.len();
        total_calls += facts.calls.len();
        if facts.partial {
            total_partial += 1;
        }
        let entry = per_lang
            .entry(language_name(language).to_string())
            .or_default();
        entry.0 += 1;
        entry.1 += facts.symbols.len();
        entry.2 += facts.calls.len();
        entry.3 += usize::from(facts.partial);
    }
    let elapsed = started.elapsed();
    if let Some(message) = message {
        eprintln!("scan warning: {message}");
    }
    println!(
        "repo scan: {} files, {} bytes, {} symbols, {} calls, {} partial, {:.3} s single thread",
        files.len(),
        total_bytes,
        total_symbols,
        total_calls,
        total_partial,
        elapsed.as_secs_f64()
    );
    for (lang, (count, symbols, calls, partial)) in &per_lang {
        println!("  {lang}: {count} files, {symbols} symbols, {calls} calls, {partial} partial");
    }

    assert!(total_symbols >= 19_000, "symbols: {total_symbols}");
    if !cfg!(debug_assertions) {
        assert!(
            elapsed.as_secs_f64() <= 6.0,
            "single-thread scan took {:.3} s",
            elapsed.as_secs_f64()
        );
    }
}

fn language_name(language: GraphLanguage) -> &'static str {
    match language {
        GraphLanguage::Rust => "rust",
        GraphLanguage::Typescript => "typescript",
        GraphLanguage::Tsx => "tsx",
        GraphLanguage::Javascript => "javascript",
        GraphLanguage::Python => "python",
    }
}
