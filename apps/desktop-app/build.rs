use std::fs;
use std::path::Path;

fn main() {
    let target = std::env::var("TARGET").expect("Cargo must set TARGET for the desktop build");
    println!("cargo:rustc-env=WIND_BUILD_TARGET={target}");
    ensure_frontend_dist();
    tauri_build::build()
}

/// `generate_context!` resolves `build.frontendDist` at compile time and panics
/// when the directory is missing (tauri-codegen `context.rs`). Every CI job runs
/// plain `cargo build --workspace`, and some of them run on machines with no Node
/// installed at all, so the build must not depend on `npm run build` having run
/// first.
///
/// Only the *absence* of the directory is repaired. A real `vite build` output
/// is left untouched, so a stale `dist` is never silently replaced by the
/// placeholder -- that is the case the CI `cargo tauri build --no-bundle` step
/// exists to catch.
fn ensure_frontend_dist() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist");
    if dist.is_dir() {
        return;
    }
    fs::create_dir_all(&dist).expect("cannot create the frontend dist directory");
    fs::write(
        dist.join("index.html"),
        "<!doctype html><meta charset=\"utf-8\"><title>frontend not built</title>\
         <p>Run <code>npm run build</code> in apps/desktop-app before packaging.",
    )
    .expect("cannot write the frontend placeholder");
}
