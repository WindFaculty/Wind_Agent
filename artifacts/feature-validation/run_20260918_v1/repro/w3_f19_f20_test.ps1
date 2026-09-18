param(
    [ValidateSet("f19", "f20", "all")]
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

if ($Group -eq "f19" -or $Group -eq "all") {
    Run-Case -Case "F19-01" -Feature "F19" -LogFile "f19_01.log" -Commands @(
        "cargo test -p wind-integration-unity --lib",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t01"
    )
    Run-Case -Case "F19-02" -Feature "F19" -LogFile "f19_02.log" -Commands @(
        "cargo test -p wind-integration-unity --lib property_change_is_idempotent_and_auditable",
        "cargo test -p wind-integration-unity --lib reopened_projects_keep_their_identity",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t01"
    )
    Run-Case -Case "F19-03" -Feature "F19" -LogFile "f19_03.log" -Commands @(
        "cargo test -p wind-integration-unity --lib capability",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t05"
    )
    Run-Case -Case "F19-04" -Feature "F19" -LogFile "f19_04.log" -Commands @(
        "cargo test -p wind-integration-unity --lib domain_reload",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t01"
    )
    Run-Case -Case "F19-05" -Feature "F19" -LogFile "f19_05.log" -Commands @(
        "cargo test -p wind-integration-unity --lib resource",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t03"
    )
    Run-Case -Case "F19-06" -Feature "F19" -LogFile "f19_06.log" -Commands @(
        "cargo test -p wind-integration-unity --lib capability",
        "cargo test -p wind-integration-unity --lib old_engines_expose_capability_gaps_instead_of_guessing"
    )
}

if ($Group -eq "f20" -or $Group -eq "all") {
    Run-Case -Case "F20-01" -Feature "F20" -LogFile "f20_01.log" -Commands @(
        "cargo test -p wind-integration-unreal --lib",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t02"
    )
    Run-Case -Case "F20-02" -Feature "F20" -LogFile "f20_02.log" -Commands @(
        "cargo test -p wind-integration-unreal --lib an_import_crashes_after_commit_and_reconciles",
        "cargo test -p wind-integration-unreal --lib a_replayed_import_is_not_applied_twice",
        "cargo test -p wind-integration-unreal --lib an_external_edit_is_visible_in_the_checkpoint_diff",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t02"
    )
    Run-Case -Case "F20-03" -Feature "F20" -LogFile "f20_03.log" -Commands @(
        "cargo test -p wind-integration-unreal --lib capability",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t05"
    )
    Run-Case -Case "F20-04" -Feature "F20" -LogFile "f20_04.log" -Commands @(
        "cargo test -p wind-integration-unreal --lib crash",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t02"
    )
    Run-Case -Case "F20-05" -Feature "F20" -LogFile "f20_05.log" -Commands @(
        "cargo test -p wind-integration-unreal --lib resource",
        "cargo test -p wind-integration-unreal --lib published_tools_are_valid",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t03"
    )
    Run-Case -Case "F20-06" -Feature "F20" -LogFile "f20_06.log" -Commands @(
        "cargo test -p wind-integration-unreal --lib version",
        "cargo test -p wind-runtime --test engine_recovery -- wa07_t05"
    )
}

Write-Output "DONE group=$Group"
