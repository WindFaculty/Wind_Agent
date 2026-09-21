# OpenCode Worker Smoke Test Report

- **Status:** SUCCESS
- **Timestamp (ISO-8601):** 2026-09-21T19:59:45+07:00
- **Timestamp (local):** 2026-09-21 19:59:45 +07:00
- **Repository:** `D:\code_ca_nhan\WindAgent`
- **Toolchain:** rustc 1.97.1 (8bab26f4f 2026-07-14) / cargo 1.97.1 (c980f4866 2026-06-30)
- **OS:** Windows 11 (win32)

## Workspace Metadata

| Field | Value |
| --- | --- |
| Workspace edition (`[workspace.package].edition`) | `2021` |
| Workspace members count (`[workspace.members]`) | 36 |
| Workspace version | `0.1.0` |
| Workspace rust-version | `1.97` |

## Validation Command

```sh
cargo check -p wind-kernel
```

## Validation Output

```text
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.07s
```

- **Exit code:** 0
- **Result:** PASS (crate `kernel/wind-kernel` type-checks successfully)

## Notes

- `Cargo.toml` was inspected read-only; no production files were modified.
- This report is the only file created by this validation run.
