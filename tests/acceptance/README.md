# tests/acceptance

Acceptance chạy qua script tổng và các script acceptance riêng. Tất cả script nằm
ở `scripts/` (không có script trong thư mục này trừ tài liệu này).

## G01 clean acceptance

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/acceptance.ps1
```

`scripts/acceptance.ps1` thực hiện flow G01-11 (clean → bootstrap ×2 → toolchain →
build `--locked` → lint → Rust tests → Python contract → schema generate/drift →
config → redaction → dependency self-test → `wind --version` → `wind doctor` +
`--json` → shutdown → Python protocol → bootstrap lại) và ghi evidence JSON tại
`docs/operations/evidence/g01/acceptance.json`.

## P23 global installation (wind.exe + PATH)

Cài user-scope không cần Administrator: `scripts/install.ps1` /
`scripts/uninstall.ps1`; hướng dẫn và exit gate tại
[docs/operations/installation.md](../../docs/operations/installation.md).
Kiểm chứng (isolated install root, `-PathScope Process`, không đụng PATH thật):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tests/acceptance/p23_install_test.ps1
```

## P22 CLI product contract

Contract bề mặt CLI (`wind` interactive, `wind run`, `wind doctor`, `--json`
machine mode, exit codes) đã khóa tại
[docs/contracts/cli.md](../../docs/contracts/cli.md).
Kiểm chứng (spawn binary thật, không cần credential/provider):

```powershell
cargo test -p wind-cli --test p22_cli_contract
```

## P21 external campaign spec

Đã bị gỡ cùng bản đặc tả P21 — validator chỉ kiểm một file `.md` đã xoá khỏi
repo nên không thể chạy được. Nếu spec P21 được viết lại, tạo lại cả validator
và mục này cùng lúc.

## Benchmark spec


```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tests/acceptance/benchmark_spec_test.ps1
```
