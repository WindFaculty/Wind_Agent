//! Renderer contract for the unbundled UI in `ui/`.
//!
//! The renderer ships as plain files (`frontendDist` -> `ui`), so nothing in the
//! compile graph notices a renamed `id`, a dropped `data-control` button or a
//! `csp` that went back to `null`. These tests are the missing link: they read
//! the real `index.html` / `ui/*.js` / `tauri.conf.json` off disk and assert the
//! three files still agree with each other.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn read(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Every renderer script, concatenated in load order. The UI ships unbundled,
/// so the contract spans all of `ui/*.js` — reading only `app.js` would leave
/// the other files unchecked.
fn read_ui_js() -> String {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("cannot list {}: {error}", dir.display()))
        .map(|entry| entry.expect("readable dir entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "js"))
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "no renderer script found in {}",
        dir.display()
    );
    files
        .iter()
        .map(|path| {
            let source = fs::read_to_string(path)
                .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
            format!("\n// {}\n{source}", path.display())
        })
        .collect()
}

/// The double-quoted first argument of every `<prefix>` occurrence, e.g. `$("x")`.
/// Whitespace before the string is skipped: several call sites wrap a long id
/// onto its own line (`text(\n  "run-tree-summary",`).
fn quoted_args(source: &str, prefix: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find(prefix) {
        rest = rest[at + prefix.len()..].trim_start();
        if !rest.starts_with('"') {
            continue;
        }
        let Some(end) = rest[1..].find('"') else {
            break;
        };
        found.push(rest[1..1 + end].to_string());
        rest = &rest[end + 1..];
    }
    found
}

/// Every `<name>="value"` in the markup, as a set.
fn attributes(html: &str, name: &str) -> BTreeSet<String> {
    let needle = format!("{name}=\"");
    let mut values = BTreeSet::new();
    let mut cursor = 0usize;
    while let Some(at) = html[cursor..].find(&needle) {
        let start = cursor + at;
        let value_start = start + needle.len();
        let Some(end) = html[value_start..].find('"') else {
            break;
        };
        // `data-id="x"` is not an `id`: skip when the name is glued to a longer one.
        if !html[..start].ends_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_') {
            values.insert(html[value_start..value_start + end].to_string());
        }
        cursor = value_start + end + 1;
    }
    values
}

#[test]
fn every_id_app_js_looks_up_exists_in_index_html() {
    let html = read("ui/index.html");
    let js = read_ui_js();

    // `$(id)` is the renderer helper (app.js:20). `text` and `renderDeliverable`
    // take an id as their first argument and funnel it into the same lookup.
    let mut used = BTreeSet::new();
    for prefix in [
        "$(",
        "document.getElementById(",
        "text(",
        "renderDeliverable(",
    ] {
        used.extend(quoted_args(&js, prefix));
    }

    // Guard against a broken extractor passing vacuously.
    assert!(
        used.len() >= 10,
        "only {} ids found across ui/*.js - the extractor is broken, not the UI",
        used.len()
    );

    let declared = attributes(&html, "id");
    let missing: Vec<&str> = used.difference(&declared).map(String::as_str).collect();
    assert!(
        missing.is_empty(),
        "{} of the {} ids used by the renderer scripts are missing from ui/index.html: {}",
        missing.len(),
        used.len(),
        missing.join(", ")
    );
}

#[test]
fn data_attributes_app_js_relies_on_exist_in_index_html() {
    let html = read("ui/index.html");
    let js = read_ui_js();

    let tabs = attributes(&html, "data-tab");
    let rendered_controls = attributes(&html, "data-control");
    assert!(
        !tabs.is_empty(),
        "no data-tab in ui/index.html; app.js toggles .tab panels"
    );
    assert!(
        !rendered_controls.is_empty(),
        "no data-control in ui/index.html; app.js drives button[data-control]"
    );

    // Each key of the `controls` map in updateControlAvailability must be a
    // rendered button, else it falls back to "Unsupported control." forever.
    let map = js
        .split_once("const controls = {")
        .unwrap_or_else(|| {
            panic!("the renderer scripts no longer declare `const controls = {{`; update this test")
        })
        .1
        .split_once("};")
        .unwrap_or_else(|| panic!("the `controls` map is no longer terminated; update this test"))
        .0;
    let mut declared_controls = BTreeSet::new();
    for line in map.lines() {
        if let Some((key, _)) = line.trim().split_once(": [") {
            declared_controls.insert(key.trim().to_string());
        }
    }
    assert!(
        !declared_controls.is_empty(),
        "no control keys parsed from the `controls` map"
    );
    let missing: Vec<&str> = declared_controls
        .difference(&rendered_controls)
        .map(String::as_str)
        .collect();
    assert!(
        missing.is_empty(),
        "app.js handles these controls but ui/index.html renders no button for them: {}",
        missing.join(", ")
    );

    // Tabs app.js can activate, and the `#tab-<name>` panel activateTab reveals.
    let ids = attributes(&html, "id");
    for name in quoted_args(&js, "activateTab(")
        .iter()
        .map(String::as_str)
        .chain(tabs.iter().map(String::as_str))
    {
        assert!(
            tabs.contains(name) && ids.contains(&format!("tab-{name}")),
            "tab `{name}` is not a complete tab: ui/index.html needs both data-tab=\"{name}\" and id=\"tab-{name}\""
        );
    }
}

#[test]
fn tauri_config_keeps_the_ui_frontend_and_a_real_csp() {
    let conf: Value = serde_json::from_str(&read("tauri.conf.json"))
        .unwrap_or_else(|error| panic!("tauri.conf.json is not valid JSON: {error}"));

    // The renderer is bundled by Vite now, so `frontendDist` is the build output
    // rather than the checked-in `ui/` directory. Pin the value AND resolve it:
    // `generate_context!` panics at compile time when this path is missing, so a
    // typo here breaks every `cargo build` in CI rather than one app.
    let frontend_dist = conf["build"]["frontendDist"]
        .as_str()
        .unwrap_or_else(|| panic!("build.frontendDist is missing: {conf}"));
    assert_eq!(
        frontend_dist, "dist",
        "build.frontendDist must stay `dist`; the Vite root is apps/desktop-app \
         (see vite.config.ts) and the output lands one level below the manifest"
    );
    let resolved = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(frontend_dist);
    assert!(
        resolved.is_dir(),
        "build.frontendDist points at {} which does not exist; build.rs creates it \
         as a placeholder, so this means build.rs did not run",
        resolved.display()
    );

    let security = &conf["app"]["security"];
    let csp = &security["csp"];
    assert!(
        csp.is_string() && !csp.as_str().unwrap_or_default().trim().is_empty(),
        "app.security.csp is {csp} - `null` disables the CSP entirely (P0 security finding); \
         set a real policy and keep it non-null"
    );

    // A non-null check is too weak on its own. The cheapest way to make the Vite
    // dev server work is to widen the *production* policy, and that passes the
    // assertion above while shipping a weakened CSP forever. The dev-only
    // relaxations must therefore appear under `devCsp` and nowhere else.
    let dev_csp = security["devCsp"]
        .as_str()
        .unwrap_or_else(|| panic!("app.security.devCsp is missing; without it the production CSP is used in dev too"));
    let production = csp.as_str().unwrap_or_default();
    for relaxation in ["unsafe-eval", "localhost:5173"] {
        assert!(
            !production.contains(relaxation),
            "the production csp must not contain `{relaxation}`; it is a dev-server \
             requirement and leaks into the shipped app if it is relaxed here: {production}"
        );
        assert!(
            dev_csp.contains(relaxation),
            "app.security.devCsp must contain `{relaxation}` or the Vite dev server \
             cannot run under the production policy: {dev_csp}"
        );
    }
}
