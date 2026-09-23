# CUA-01: Pinned Cua source baseline

- WindAgent SHA: `df83f940be90b21c2802b9df7e49e3885aa353f8`.
- Cua repository: `https://github.com/trycua/cua`.
- Cua source SHA: `912a4550b72a770f3a21e1f3453961a9eca9de08`; commit `ci(cua-driver): resume private evidence downloads by artifact digest (#4043)`, dated 2026-09-23 03:40:26 +0200. Pinned by `git rev-parse HEAD` in a separate shallow research clone.
- Source versions at that SHA: `libs/cua-driver/rust/VERSION` = `0.28.2`; `libs/python/cua-sandbox/VERSION` = `0.8.0`.
- Root `LICENSE.md`: MIT, Copyright (c) 2025 Cua AI, Inc.; copies or substantial source portions require preservation of copyright and permission notice. `platform-windows/src/lib.rs` credits Interface-Agent (its [MIT license](https://github.com/francedot/Interface-Agent/blob/main/LICENSE)) and trope-cua (identified as MIT in Cua source) as prior art. No source is copied here.
- Cua's `libs/cua-driver/scripts/node-runtime-NOTICE.md` identifies an optional compatibility Node runtime derived from `uniffi-bindgen-react-native` under MPL-2.0. `libs/cua-driver/docs/perception-third-party-notices.md` says the default Driver excludes perception; the optional OmniParser input is AGPL-3.0-only and marked license-review-required. This integration must omit those optional artifacts unless their exact packaged notices, source and licenses are separately approved. A complete third-party inventory for a future Driver binary is still required before redistribution.
- Research location: `D:\code_ca_nhan\WindAgent\target\cua-source-shallow`, outside the WindAgent production worktree and under Git-ignored `target`. The clone is a shallow, blob-filtered sparse checkout containing the Driver core/SDK/Windows crates, Sandbox, computer server and Windows VM integration tests. `git status --short --branch` reports a clean `main...origin/main` checkout at the pinned SHA. It is source-reviewable but is not a full monorepo build checkout. A prior full-history clone stalled and was removed after the sparse checkout succeeded.
- Host OS: Windows build `10.0.26200.9457`, edition `CoreSingleLanguage` (Home). `New-VM` command was not found, including an unrestricted probe. `qemu-system-x86_64` was not on PATH. Docker CLI 29.7.2 is installed, but the Linux engine named pipe does not exist. Unrestricted `wsl --status` reports WSL2 with default `docker-desktop` distribution; Cua's `wsl -e bash -c 'test -e /dev/kvm && which qemu-system-x86_64'` probe fails because that distribution has no `bash`.

## Components present in the pinned tree

`libs/cua-driver/rust/crates` includes `cua-driver-core`, `cua-driver-contract`, `cua-driver-sdk`, `platform-windows`, `cua-driver-uia`, platform Linux/macOS crates and testkit. `libs/python/cua-sandbox` contains runtime implementations for Hyper-V, QEMU, Docker, Lume and others. `libs/python/computer-server` contains server and browser modules. `tests/integration/sandbox_sdk` includes Windows local and cloud VM tests.

## Initial source-grounded Windows sandbox finding

`libs/python/cua-sandbox/cua_sandbox/runtime/hyperv.py` implements Windows VM boot with layered VHDX disks, a guest computer server, readiness polling, and stop/disk cleanup. Its module states a requirement for Windows Pro/Enterprise/Education with Hyper-V; `start` checks for `New-VM`. That path is not available on this Home edition host as currently probed.

`libs/python/cua-sandbox/cua_sandbox/runtime/qemu.py` provides Docker, bare-metal and WSL2 QEMU modes. Windows guests require an image and computer server. Bare-metal QEMU is not on PATH; Docker daemon is unavailable; the configured WSL2 distribution cannot run Cua's bash-based availability probe. Guest image availability has not been established. Thus no usable local Cua Sandbox backend has been demonstrated on this host.

These are capability probes and source findings, **not** a claim that the full Windows sandbox integration gate is met.

## Driver build probe

`cargo build --locked -p cua-driver --bin cua-driver` from the pinned sparse Rust workspace could download and compile 155 crates with network access, then failed in `msvc_spectre_libs v0.1.3`: no MSVC Spectre-mitigated libraries were found. `cargo tree -i msvc_spectre_libs -p cua-driver --locked` traces this to `regorus v0.10.1`, enabled by `cua-driver-core`'s default `rego` feature. No Cua binary was produced, so no real Driver automation was claimed. Changing the pinned source's default features merely to bypass this prerequisite was not used as acceptance evidence.
