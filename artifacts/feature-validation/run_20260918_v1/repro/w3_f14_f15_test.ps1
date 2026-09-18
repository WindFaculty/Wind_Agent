param(
    [ValidateSet("f14", "f15", "all")]
    [string]$Group = "all"
)

$ErrorActionPreference = "Continue"
$root = "D:\code_ca_nhan\WindAgent"
Set-Location -LiteralPath $root

$run = "run_20260918_v1"
$ev = Join-Path $root "artifacts\feature-validation\run_20260918_v1\evidence"
$cmdlog = Join-Path $root "artifacts\feature-validation\run_20260918_v1\commands.jsonl"

$hostName = $env:COMPUTERNAME
$os = (Get-CimInstance Win32_OperatingSystem).Caption
$stamp = (Get-Date).ToString("o")
$rustc = (& rustc --version)
$cargo = (& cargo --version)

function Run-Case {
    param(
        [string]$Case,
        [string]$Feature,
        [string]$LogFile,
        [string[]]$Commands
    )
    $log = Join-Path $ev $LogFile
    Set-Content -LiteralPath $log -Encoding UTF8 -Value @(
        "== $Case feature $Feature ==",
        "run_id=$run",
        "date=$stamp",
        "host=$hostName",
        "os=$os",
        "rustc=$rustc",
        "cargo=$cargo",
        ""
    )
    foreach ($c in $Commands) {
        $ts = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        Add-Content -LiteralPath $log -Encoding UTF8 -Value ""
        Add-Content -LiteralPath $log -Encoding UTF8 -Value "### $c"
        $out = & cmd /c "$c 2>&1"
        $code = $LASTEXITCODE
        $out | Add-Content -LiteralPath $log -Encoding UTF8
        Add-Content -LiteralPath $log -Encoding UTF8 -Value ""
        Add-Content -LiteralPath $log -Encoding UTF8 -Value "EXIT_CODE=$code"
        $entry = [ordered]@{
            command   = $c
            exit_code = $code
            timestamp = $ts
            feature   = $Feature
            worker    = "w3"
            case_id   = $Case
        } | ConvertTo-Json -Compress
        Add-Content -LiteralPath $cmdlog -Encoding UTF8 -Value $entry
        Write-Output "[$Case] exit=$code :: $c"
    }
}

if ($Group -eq "f14" -or $Group -eq "all") {
    Run-Case -Case "F14-01" -Feature "F14" -LogFile "f14_01.log" -Commands @(
        "cargo test -p wind-platform --test migrations"
    )
    Run-Case -Case "F14-02" -Feature "F14" -LogFile "f14_02.log" -Commands @(
        "cargo test -p wind-platform --test transactions",
        "cargo test -p wind-adapters --test event_sequence"
    )
    Run-Case -Case "F14-03" -Feature "F14" -LogFile "f14_03.log" -Commands @(
        "cargo test -p wind-adapters --test event_sequence -- duplicate",
        "cargo test -p wind-runtime --test durable_runtime g02_event_cursor_replay_and_dedup"
    )
    Run-Case -Case "F14-04" -Feature "F14" -LogFile "f14_04.log" -Commands @(
        "cargo test -p wind-runtime --test durable_runtime g02_second_runtime_for_same_root_is_busy",
        "cargo test -p wind-router --test router_persistence_and_recovery -- stale_generation"
    )
    Run-Case -Case "F14-05" -Feature "F14" -LogFile "f14_05.log" -Commands @(
        "cargo test -p wind-adapters --test storage_handle",
        "cargo test -p wind-adapters --test sqlite_bootstrap -- writer"
    )
    Run-Case -Case "F14-06" -Feature "F14" -LogFile "f14_06.log" -Commands @(
        "cargo test -p wind-platform --test migrations -- rollback",
        "cargo test -p wind-platform --test migrations -- upgrade",
        "cargo test -p wind-platform --test migrations -- unknown",
        "cargo test -p wind-platform --test migrations -- checksum"
    )
    Run-Case -Case "F14-07" -Feature "F14" -LogFile "f14_07.log" -Commands @(
        "cargo test -p wind-adapters --test sqlite_bootstrap"
    )
}

if ($Group -eq "f15" -or $Group -eq "all") {
    Run-Case -Case "F15-01" -Feature "F15" -LogFile "f15_01.log" -Commands @(
        "cargo test -p wind-router --test router_persistence_and_recovery -- idempotent",
        "cargo test -p wind-runtime --test durable_runtime g02_command_idempotency",
        "cargo test -p wind-runtime --test durable_runtime g02_concurrent_duplicate_commands_create_one_mutation"
    )
    Run-Case -Case "F15-02" -Feature "F15" -LogFile "f15_02.log" -Commands @(
        "cargo test -p wind-runtime --test durable_runtime",
        "cargo test -p wind-cli --test crash_recovery"
    )
    Run-Case -Case "F15-03" -Feature "F15" -LogFile "f15_03.log" -Commands @(
        "cargo test -p wind-router --test router_persistence_and_recovery -- recovery_pending",
        "cargo test -p wind-router --test router_persistence_and_recovery -- waiting"
    )
    Run-Case -Case "F15-04" -Feature "F15" -LogFile "f15_04.log" -Commands @(
        "cargo test -p wind-router --test router_persistence_and_recovery -- crash",
        "cargo test -p wind-router --test router_persistence_and_recovery"
    )
    Run-Case -Case "F15-05" -Feature "F15" -LogFile "f15_05.log" -Commands @(
        "cargo test -p wind-runtime --test restore_gates",
        "cargo test -p wind-runtime --test durable_runtime g02_backup_restore_roundtrip",
        "cargo test -p wind-runtime --test durable_runtime g02_artifact_integrity_and_orphan_reconciliation",
        "cargo test -p wind-cli --test session_cli -- cli_artifact_and_backup_roundtrip"
    )
    Run-Case -Case "F15-06" -Feature "F15" -LogFile "f15_06.log" -Commands @(
        "cargo test -p wind-runtime --test restore_gates -- corrupt",
        "cargo test -p wind-platform --lib -- restore",
        "cargo test -p wind-platform --lib -- backup"
    )
    Run-Case -Case "F15-07" -Feature "F15" -LogFile "f15_07.log" -Commands @(
        "cargo test -p wind-runtime --test restore_gates -- wa10_t02"
    )
}

Write-Output "DONE group=$Group"
