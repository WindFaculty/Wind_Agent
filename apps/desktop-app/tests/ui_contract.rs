//! Renderer contract.
//!
//! Two gates, and what they replaced is worth writing down.
//!
//! - The command surface (`every_renderer_command_is_registered`,
//!   `every_registered_command_is_used_or_declared_unused`,
//!   `every_registered_command_has_a_typed_binding`,
//!   `command_arguments_match_the_rust_signatures`) reconciles
//!   `src/commands.ts` and `src/bindings.ts` against `src/main.rs`. Types
//!   cannot close this gap on their own -- a command name is a plain string on
//!   the wire, and so is an argument key -- so it needs a real check.
//! - `tauri_config_keeps_the_ui_frontend_and_a_real_csp` guards the build
//!   config and is independent of the renderer.
//!
//! Two tests that used to live here are **gone, not moved**, and that is the
//! point of the rewrite. `every_id_app_js_looks_up_exists_in_index_html` and
//! `data_attributes_app_js_relies_on_exist_in_index_html` existed because the
//! old renderer put `getElementById("x")` in one file and `id="x"` in another,
//! with nothing in the compile graph connecting them. In JSX the element and
//! the string that finds it are one tree: `TABS` is a string-literal union
//! paired with `Record<TabName, ...>` of panels (`src/App.tsx`), so a tab with
//! no panel is a compile error, and `CONTROL_HANDLERS: Record<RowControl, ...>`
//! (`src/panels/RunPanel.tsx`) does the same for a control the backend accepts
//! but the UI forgot. Both are stronger than a regex and cost nothing at
//! runtime, so a test of the old shape could now only assert that a file
//! exists.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn read(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Every source file that may declare a `#[tauri::command]`: `main.rs` plus
/// one module per feature under `src/commands/`. The registry itself stays in
/// `main.rs` (parsed by `registered_commands`), but the command definitions
/// moved to their owning module in the Desktop V1 foundation, so the
/// parameter extractor must follow them.
fn command_sources() -> String {
    let mut sources = read("src/main.rs");
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    entries.sort();
    for path in entries {
        sources.push_str(
            &fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display())),
        );
        sources.push('\n');
    }
    sources
}

/// Command names registered with Tauri, read out of the `generate_handler!`
/// block in `src/main.rs`.
fn registered_commands() -> BTreeSet<String> {
    let source = read("src/main.rs");
    let (_, tail) = source
        .split_once("tauri::generate_handler![")
        .unwrap_or_else(|| {
            panic!("src/main.rs no longer calls tauri::generate_handler![...]; update this test")
        });
    let (block, _) = tail.split_once("])").unwrap_or_else(|| {
        panic!("the generate_handler! list is no longer terminated; update this test")
    });

    let mut names = BTreeSet::new();
    for line in block.lines() {
        let name = line.trim().trim_end_matches(',').trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
            continue;
        }
        assert!(
            names.insert(name.to_string()),
            "generate_handler! registers `{name}` twice"
        );
    }
    // Anchors rather than a count: a count can be satisfied by a partially
    // working extractor, whereas the first and last registration must both be
    // found for the block to have been read start to finish.
    for anchor in ["app_status", "diagnostic_export"] {
        assert!(
            names.contains(anchor),
            "`{anchor}` is missing from the {}-command set parsed out of generate_handler! - \
             the extractor, not main.rs, is broken",
            names.len()
        );
    }
    names
}

/// The double-quoted entries of a `const NAME = [...] as const satisfies ...;`
/// block, as a set. Only literal strings count; an identifier there would be a
/// computed list this test cannot verify, so it fails rather than pass quietly.
fn declared_commands(source: &str, const_name: &str) -> BTreeSet<String> {
    let needle = format!("const {const_name} = [");
    let (_, tail) = source
        .split_once(&needle)
        .unwrap_or_else(|| panic!("no `const {const_name} = [` found; update this test"));
    let (block, _) = tail.split_once("]").unwrap_or_else(|| {
        panic!("`{const_name}` is no longer an array literal; update this test")
    });

    let mut names = BTreeSet::new();
    for line in block.lines() {
        let name = line
            .trim()
            .trim_end_matches(',')
            .trim()
            .trim_start_matches('"')
            .trim_end_matches('"')
            .trim();
        if name.is_empty() {
            continue;
        }
        assert!(
            name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
            "`{const_name}` holds a computed entry `{name}`; this test only reads string literals"
        );
        assert!(
            names.insert(name.to_string()),
            "`{const_name}` lists `{name}` twice"
        );
    }
    assert!(
        !names.is_empty(),
        "no entries parsed from `{const_name}`; the extractor is broken"
    );
    names
}

#[test]
fn every_renderer_command_is_registered() {
    let declared = declared_commands(&read("src/commands.ts"), "RENDERER_COMMANDS");
    let registered = registered_commands();
    let missing: Vec<&str> = declared
        .difference(&registered)
        .map(String::as_str)
        .collect();
    assert!(
        missing.is_empty(),
        "src/commands.ts calls {} command(s) main.rs does not register: {}",
        missing.len(),
        missing.join(", ")
    );
}

#[test]
fn every_registered_command_is_used_or_declared_unused() {
    let registered = registered_commands();
    let mut known = declared_commands(&read("src/commands.ts"), "RENDERER_COMMANDS");
    known.extend(declared_commands(
        &read("src/commands.ts"),
        "UNUSED_COMMANDS",
    ));

    let orphans: Vec<&str> = registered.difference(&known).map(String::as_str).collect();
    assert!(
        orphans.is_empty(),
        "main.rs registers {} command(s) the renderer never calls and does not declare in \
         UNUSED_COMMANDS: {} - add the call site, or list it there so the dead surface is a \
         decision rather than an accident",
        orphans.len(),
        orphans.join(", ")
    );
}

/// The `CommandMap` in `bindings.ts` must describe every registered command.
/// The `satisfies` clause in `commands.ts` proves the reverse direction at
/// compile time, but only the Rust list knows the true surface.
#[test]
fn every_registered_command_has_a_typed_binding() {
    let source = read("src/bindings.ts");
    let (_, tail) = source
        .split_once("export interface CommandMap {")
        .unwrap_or_else(|| {
            panic!("src/bindings.ts no longer declares `export interface CommandMap {{`; update this test")
        });
    let (block, _) = tail
        .split_once("\n}")
        .unwrap_or_else(|| panic!("CommandMap is no longer terminated; update this test"));

    let described: BTreeSet<String> = block
        .lines()
        .filter_map(|line| {
            let name = line.trim().trim_end_matches(';').trim();
            let (name, _ty) = name.split_once(':')?;
            let name = name.trim();
            name.chars()
                .all(|c| c.is_ascii_lowercase() || c == '_')
                .then(|| name.to_string())
        })
        .collect();

    let registered = registered_commands();
    let untyped: Vec<&str> = registered
        .difference(&described)
        .map(String::as_str)
        .collect();
    assert!(
        untyped.is_empty(),
        "{} of the {} registered commands have no entry in CommandMap, so a page calling them \
         gets `undefined` at runtime with no compiler complaint: {}",
        untyped.len(),
        registered.len(),
        untyped.join(", ")
    );
}

/// Every `#[tauri::command]` in `src/main.rs` mapped to its Rust parameter
/// names, with Tauri-injected `state` removed. Signatures span lines in several
/// places (`set_privacy_mode`), so the parameter list is read with a paren
/// balance rather than line by line.
fn command_parameters() -> BTreeMap<String, BTreeSet<String>> {
    let source = command_sources();
    let attribute = "#[tauri::command]";
    let mut commands = BTreeMap::new();
    let mut rest = source.as_str();

    while let Some(at) = rest.find(attribute) {
        rest = &rest[at + attribute.len()..];
        let Some(open) = rest.find('(') else { break };
        let name = rest[..open]
            .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
            .find(|part| !part.is_empty())
            .unwrap_or_default()
            .to_string();

        // `stub!` declares `#[tauri::command]` once in its template with a
        // `$name` placeholder; that is not a command. The invocations are
        // parsed after this loop.
        if name.is_empty() || rest[..open].trim_end().ends_with("$name") {
            rest = &rest[open..];
            continue;
        }

        let mut depth = 0usize;
        let mut close = None;
        for (offset, ch) in rest[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { break };

        let parameters: BTreeSet<String> = rest[open + 1..close]
            .split(',')
            .filter_map(|parameter| {
                let (name, _ty) = parameter.split_once(':')?;
                let name = name.trim();
                // `state` is injected by Tauri, not sent by the renderer.
                (!name.is_empty() && name != "state").then(|| name.to_string())
            })
            .collect();
        assert!(
            commands.insert(name.clone(), parameters).is_none(),
            "main.rs declares two command fns named `{name}`"
        );
        rest = &rest[close..];
    }

    // V1 stubs are generated by the `stub!` macro to keep the module readable;
    // parse its invocations so the parameter reconciliation sees them too.
    for line in source.lines() {
        let trimmed = line.trim();
        let Some(inner) = trimmed.strip_prefix("stub!(") else {
            continue;
        };
        let inner = inner.trim_end_matches(';').trim_end_matches(')').trim();
        let mut parts = inner.split(',');
        let name = parts.next().unwrap_or_default().trim();
        assert!(
            !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
            "`stub!` invocation `{trimmed}` does not name a snake_case command"
        );
        let mut parameters = BTreeSet::new();
        if parts.next().is_some_and(|part| part.trim() == "query") {
            parameters.insert("query".to_string());
        }
        assert!(
            commands.insert(name.to_string(), parameters).is_none(),
            "`{name}` is declared twice (a `#[tauri::command]` fn and a `stub!` invocation)"
        );
    }

    assert!(
        commands.len() >= 25,
        "only {} #[tauri::command] fns parsed from main.rs - the extractor is broken",
        commands.len()
    );
    commands
}

/// The keys declared per command in the `CommandArgs` interface of
/// `bindings.ts`. A command whose args are `undefined` maps to an empty set.
fn declared_arguments() -> BTreeMap<String, BTreeSet<String>> {
    let source = read("src/bindings.ts");
    let (_, tail) = source
        .split_once("export interface CommandArgs {")
        .unwrap_or_else(|| {
            panic!("src/bindings.ts no longer declares `export interface CommandArgs {{`; update this test")
        });
    let (block, _) = tail
        .split_once("\n}")
        .unwrap_or_else(|| panic!("CommandArgs is no longer terminated; update this test"));

    let mut arguments: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut open: Option<String> = None;

    for line in block.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();

        if indent == 2 {
            // `  command_name: <type>;`: either a command taking no arguments,
            // or one whose object type opens here and closes further down.
            let Some((name, value)) = trimmed.split_once(':') else {
                continue;
            };
            let name = name.trim();
            if !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                continue;
            }
            let value = value.trim().trim_end_matches(';').trim();
            let inline = value
                .strip_prefix('{')
                .and_then(|rest| rest.strip_suffix('}'))
                .unwrap_or("");
            let mut keys: BTreeSet<String> = BTreeSet::new();
            if value == "{" {
                open = Some(name.to_string());
            } else {
                keys.extend(object_keys(inline));
            }
            arguments.insert(name.to_string(), keys);
            continue;
        }

        let Some(name) = open.as_ref() else { continue };
        if trimmed.starts_with('}') {
            open = None;
        } else if let Some(keys) = arguments.get_mut(name) {
            keys.extend(object_keys(trimmed.trim_end_matches(',')));
        }
    }

    assert!(
        arguments.len() >= 25,
        "only {} commands parsed from CommandArgs; the extractor is broken",
        arguments.len()
    );
    arguments
}

/// `path: string;`, `constraints?: string[]` and a two-field one-liner like
/// `apply_control: { taskId: string; control: TaskControlName }` all yield the
/// key alone. Splitting on `;` as well as `,` is what keeps the last field of a
/// one-liner from being swallowed into the previous field's type.
fn object_keys(fragment: &str) -> BTreeSet<String> {
    fragment
        .split([',', ';'])
        .filter_map(|field| {
            let field = field.trim();
            let (key, _ty) = field.split_once(':')?;
            let key = key.trim().trim_end_matches('?').trim();
            (!key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric()))
                .then(|| key.to_string())
        })
        .collect()
}

/// `budgetUsd` -> `budget_usd`. The inverse of what `#[tauri::command]` does to
/// the name on the way out (`tauri-macros` `command/wrapper.rs:507`).
fn to_snake_case(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    for (index, ch) in key.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// The single most expensive mismatch in this bridge: `CommandArgs` is
/// camelCase while every payload in `bindings.ts` is snake_case, because
/// `#[tauri::command]` rewrites the argument name (`tauri-macros`
/// `command/wrapper.rs:52` and `:507`) but serde does not touch the responses.
/// Nothing in either language's compiler connects the two -- a wrong key is a
/// runtime "missing argument" error on the first click, in the shipped app.
#[test]
fn command_arguments_match_the_rust_signatures() {
    let parameters = command_parameters();
    let declared = declared_arguments();

    let mut mismatched: Vec<String> = Vec::new();
    for (command, keys) in &declared {
        let Some(expected) = parameters.get(command) else {
            mismatched.push(format!("{command}: not a #[tauri::command] in main.rs"));
            continue;
        };
        for key in keys {
            let rust_name = to_snake_case(key);
            if !expected.contains(&rust_name) {
                mismatched.push(format!(
                    "{command}: CommandArgs sends `{key}`, which main.rs does not declare \
                     (expected one of {:?})",
                    expected.iter().collect::<Vec<_>>()
                ));
            }
        }
        // And the other direction: a Rust parameter the renderer never sends.
        for rust_name in expected {
            if !keys.iter().any(|key| to_snake_case(key) == *rust_name) {
                mismatched.push(format!(
                    "{command}: main.rs declares `{rust_name}`, CommandArgs has no key for it"
                ));
            }
        }
    }

    assert!(
        mismatched.is_empty(),
        "{} argument mismatch(es) between bindings.ts and main.rs:\n  {}",
        mismatched.len(),
        mismatched.join("\n  ")
    );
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
    let dev_csp = security["devCsp"].as_str().unwrap_or_else(|| {
        panic!("app.security.devCsp is missing; without it the production CSP is used in dev too")
    });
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
