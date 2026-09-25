//! Child-process environment policy: only harmless shell basics survive.
//!
//! Host provider keys and other secrets never appear here. The allowlist is
//! deliberately platform-shaped (Windows toolchain discovery needs
//! `ProgramData`/`ProgramFiles` so rustc can find its linker).

use std::collections::BTreeMap;

/// Default environment passed to child processes: only harmless shell basics.
pub fn sanitized_environment(overrides: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Ok(path) = std::env::var("PATH") {
        env.insert("PATH".to_string(), path);
    }
    if let Ok(system_root) = std::env::var("SystemRoot") {
        env.insert("SystemRoot".to_string(), system_root);
    }
    if let Ok(comspec) = std::env::var("COMSPEC") {
        env.insert("COMSPEC".to_string(), comspec);
    }
    for (key, value) in std::env::vars() {
        if key.eq_ignore_ascii_case("PATHEXT")
            || key.eq_ignore_ascii_case("TEMP")
            || key.eq_ignore_ascii_case("TMP")
            || key.eq_ignore_ascii_case("USERPROFILE")
            || key.eq_ignore_ascii_case("HOMEDRIVE")
            || key.eq_ignore_ascii_case("HOMEPATH")
            || key.eq_ignore_ascii_case("LOCALAPPDATA")
            || key.eq_ignore_ascii_case("APPDATA")
            || key.eq_ignore_ascii_case("WINDIR")
            // System locations toolchains need to discover their own
            // components (e.g. rustc finding the MSVC linker through
            // `ProgramData`/`ProgramFiles`). None of these carry secrets.
            || key.eq_ignore_ascii_case("PROGRAMDATA")
            || key.eq_ignore_ascii_case("PROGRAMFILES")
            || key.eq_ignore_ascii_case("PROGRAMFILES(X86)")
            || key.eq_ignore_ascii_case("PROGRAMW6432")
            || key.eq_ignore_ascii_case("COMMONPROGRAMFILES")
            || key.eq_ignore_ascii_case("COMMONPROGRAMFILES(X86)")
            || key.eq_ignore_ascii_case("COMMONPROGRAMW6432")
            || key.eq_ignore_ascii_case("SYSTEMDRIVE")
            || key.eq_ignore_ascii_case("PROCESSOR_ARCHITECTURE")
            || key.eq_ignore_ascii_case("PROCESSOR_ARCHITEW6432")
        {
            env.insert(key, value);
        }
    }
    for (key, value) in overrides {
        env.insert(key.clone(), value.clone());
    }
    env
}
