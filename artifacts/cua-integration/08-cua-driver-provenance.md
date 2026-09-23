# CUA Driver provenance and distribution gate

- Source pin: `912a4550b72a770f3a21e1f3453961a9eca9de08` in the sparse `target/cua-source-shallow` checkout.
- Root `LICENSE.md` and `libs/cua-driver/rust/Cargo.toml` declare MIT for Cua's own source. This does not establish the licenses of the final binary's dependencies.
- Intended artifact: `cua-driver` from `libs/cua-driver/rust`, pinned binary sidecar. No binary exists because the MSVC Spectre library prerequisite is missing; see `07-cua-driver-build.md`.
- Known binary-relevant build chain from the failed build: `cua-driver` → `cua-driver-core` (default `rego`) → `regorus 0.10.1` → `msvc_spectre_libs 0.1.3`. A complete resolved dependency license inventory, notice bundle, binary hash, and redistribution decision remain open.
- Optional perception assets, including identified AGPL material, are excluded from this Driver adapter and must be reviewed separately before inclusion.

Distribution status: **BLOCKED**. Do not package the Driver until a pinned binary is built and its resolved dependencies, licenses, notices, and copied artifact hash are recorded.
