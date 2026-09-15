# tests/acceptance

Acceptance của G01 chạy qua script tổng và script acceptance đầy đủ:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/acceptance.ps1
```

`acceptance.ps1` thực hiện flow G01-11 (clean → bootstrap ×2 → toolchain →
build `--locked` → lint → Rust tests → Python contract → schema generate/drift →
config → redaction → dependency self-test → `wind --version` → `wind doctor` +
`--json` → shutdown → Python protocol → bootstrap lại) và ghi evidence JSON tại
`docs/operations/evidence/g01/acceptance.json` (17/17 bước PASS, clean flow 40.7s).

Báo cáo: [g01-test-report.md](../../docs/development/phase-01/g01/g01-test-report.md);
verdict: [g01-final-verdict.md](../../docs/development/phase-01/g01/g01-final-verdict.md).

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

Spec P21.5 (chưa chạy, `NOT_RUN`):
[docs/development/phase-21/p21-external-campaign.md](../../docs/development/phase-21/p21-external-campaign.md).
Validator (không cần network):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tests/acceptance/p21_campaign_spec_test.ps1
```
