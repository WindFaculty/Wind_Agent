# CUA-04 pinned Driver build prerequisite

- Pinned Cua SHA: `912a4550b72a770f3a21e1f3453961a9eca9de08`, verified by `git rev-parse HEAD` in `target/cua-source-shallow`.
- Installed Visual Studio: Community 2026, `18.10.12210.168` (`vswhere -latest -format json`).
- Installed MSVC toolset: `14.51.36231`, under `VC/Tools/MSVC`; Rust target `x86_64-pc-windows-msvc`, rustc `1.97.1`.
- Missing prerequisite: x64/x86 Spectre-mitigated runtime libraries. No `lib/spectre` directory exists under the installed toolset. `vswhere -requires Microsoft.VisualStudio.Component.VC.Runtimes.x86.x64.Spectre` returned no instance, and the installed package list had no Spectre entry.
- Exact component ID: `Microsoft.VisualStudio.Component.VC.Runtimes.x86.x64.Spectre`, listed for the latest MSVC toolset in [Microsoft's Visual Studio component catalog](https://learn.microsoft.com/en-us/visualstudio/install/workload-component-id-vs-enterprise?view=visualstudio).
- An additive `setup.exe modify --installPath <VS Community> --add Microsoft.VisualStudio.Component.VC.Runtimes.x86.x64.Spectre --quiet --norestart` was attempted. The installer returned promptly without output; subsequent `vswhere` and filesystem checks still show the component absent. The first attempt included `--wait`, which this installed setup.exe rejects as an unknown option; it was removed. No installed-component success is claimed. No existing component was removed.
- A `net session` elevation check under the administrator identity returned Windows error 5, Access denied. This process lacks the elevated token required by the Visual Studio installer. No installer log was written during the additive attempt. The prerequisite needs an elevated installation context; repeating the same headless command cannot resolve it.
- Build command: `rtk cargo build --locked -p cua-driver --bin cua-driver` in `target/cua-source-shallow/libs/cua-driver/rust`.
- Build result: **FAIL** at `msvc_spectre_libs v0.1.3` build script: “No spectre-mitigated libs were found.” The earlier dependency trace links it to `regorus v0.10.1` through `cua-driver-core`'s default `rego` feature. No pinned Driver binary or hash exists yet.

The source was not patched to bypass the check. The installer outcome needs an interactive/admin installation path or a working package download before the build can continue. The failed build is a toolchain prerequisite, not a WindAgent production regression.
