# Worker 3 (OpenCode) F25/F26 feature-validation runner.
# Runs the prescribed cargo/python commands per case, captures evidence logs and
# appends command + exit_code lines to commands.jsonl. No production code changes.
#
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File w3_f25_f26_runner.ps1 -Case F25-01
param(
    [string]$Case = 'ALL'
)

$ErrorActionPreference = 'Continue'
$Repo = 'D:\code_ca_nhan\WindAgent'
Set-Location $Repo

$RunDir = Join-Path $Repo 'artifacts\feature-validation\run_20260918_v1'
$EvidenceDir = Join-Path $RunDir 'evidence'
$CommandsJsonl = Join-Path $RunDir 'commands.jsonl'
$SummaryJsonl = Join-Path $RunDir 'repro\_w3_summary.jsonl'

$Cases = [ordered]@{
    'F25-01' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_01.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-platform --test log_contract'; note = $null },
            @{ cmd = 'cargo test -p wind-security --lib -- sanitization'; note = 'prescribed filter; may match 0 tests' },
            @{ cmd = 'cargo test -p wind-platform --lib -- redact'; note = 'adjacent: observability redaction unit tests' },
            @{ cmd = 'cargo test -p wind-runtime --test g03_chat -- secret_isolation'; note = 'adjacent: no plaintext credential in db/events' }
        )
    }
    'F25-02' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_02.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-security --test policy'; note = $null },
            @{ cmd = 'cargo test -p wind-security --test sandbox_preflight'; note = 'prescribed alternative suite' },
            @{ cmd = 'cargo test -p wind-security --lib -- grants'; note = 'adjacent: grant expiry/scope denial' },
            @{ cmd = 'cargo test -p wind-security --lib -- approval'; note = 'adjacent: approval expiry denial' },
            @{ cmd = 'cargo test -p wind-capture --lib -- grant'; note = 'adjacent: ungranted start rejected' },
            @{ cmd = 'cargo test -p wind-cli --lib -- session_grants_never_cross_session_tool_or_arguments'; note = 'adjacent: cross-session/task grant reuse denied' }
        )
    }
    'F25-03' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_03.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-platform --lib -- observability'; note = $null },
            @{ cmd = 'cargo test -p wind-platform --test log_contract -- correlation'; note = 'prescribed alternative (log_contract)' },
            @{ cmd = 'cargo test -p wind-runtime --test app_lifecycle -- correlation'; note = 'adjacent: bootstrap trace correlation id' },
            @{ cmd = 'cargo test -p wind-adapters --test event_sequence -- correlation'; note = 'adjacent: event chain correlation' }
        )
    }
    'F25-04' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_04.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-runtime --test soak_gates -- wa10_t04'; note = $null }
        )
    }
    'F25-05' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_05.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-cli --test p31_performance_pass'; note = $null }
        )
    }
    'F25-06' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_06.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-cli --test p30_doctor_errors_debug'; note = $null }
        )
    }
    'F25-07' = [ordered]@{
        Feature = 'F25'
        Log = 'f25_07.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-router --test router_retention'; note = $null },
            @{ cmd = 'cargo test -p wind-router --test router_production_config -- retention'; note = 'adjacent: configured retention policy' },
            @{ cmd = 'cargo test -p wind-memory --lib -- retention'; note = 'adjacent: referenced artifacts pinned' },
            @{ cmd = 'cargo test -p wind-capture --lib -- retention'; note = 'adjacent: live reference pins expired artifact' }
        )
    }
    'F26-01' = [ordered]@{
        Feature = 'F26'
        Log = 'f26_01.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-cli --test p32_release_packaging'; note = $null }
        )
    }
    'F26-02' = [ordered]@{
        Feature = 'F26'
        Log = 'f26_02.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-runtime --test installation_gates -- wa10_t01'; note = $null }
        )
    }
    'F26-03' = [ordered]@{
        Feature = 'F26'
        Log = 'f26_03.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-runtime --test upgrade_gates -- wa10_t03'; note = $null }
        )
    }
    'F26-04' = [ordered]@{
        Feature = 'F26'
        Log = 'f26_04.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-runtime --test installation_gates -- uninstall'; note = $null },
            @{ cmd = 'cargo test -p wind-supervisor --lib -- uninstall'; note = 'adjacent: uninstall plan never deletes backups' }
        )
    }
    'F26-05' = [ordered]@{
        Feature = 'F26'
        Log = 'f26_05.log'
        Commands = @(
            @{ cmd = 'cargo test -p wind-cli --test p33_windows_acceptance'; note = $null },
            @{ cmd = 'python artifacts/feature-validation/run_20260918_v1/repro/w3_ci_check.py'; note = 'inspection: CI references critical suites and no continue-on-error' }
        )
    }
    'F26-06' = [ordered]@{
        Feature = 'F26'
        Log = 'f26_06.log'
        Commands = @(
            @{ cmd = 'python scripts/generate-capability-catalog.py --check'; note = $null },
            @{ cmd = 'cargo test -p wind-evaluation --lib -- capability'; note = 'adjacent: maturity downgrade when evidence missing' },
            @{ cmd = 'cargo test -p wind-evaluation --lib -- downgraded'; note = 'adjacent: capability without evidence downgraded' },
            @{ cmd = 'cargo test -p wind-runtime --test soak_gates -- wa10_t06'; note = 'adjacent: unsupported capability named explicitly' },
            @{ cmd = 'cargo test -p wind-desktop --lib -- beta_lab'; note = 'adjacent: product UI maturity surface' }
        )
    }
}

$Header = @(
    "run_id=run_20260918_v1"
    "date=$(Get-Date -Format o)"
    "host=$env:COMPUTERNAME"
    "os=$((Get-CimInstance Win32_OperatingSystem).Caption)"
    "rustc=$(rustc --version)"
    "cargo=$(cargo --version)"
)

function Run-OneCommand {
    param([string]$CaseId, [string]$Feature, [string]$LogPath, [hashtable]$Entry)
    $cmd = $Entry.cmd
    $note = $Entry.note

    Add-Content -LiteralPath $LogPath -Value "`n### $cmd"
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $output = Invoke-Expression "$cmd 2>&1" | Out-String
    $code = $LASTEXITCODE
    if ($null -eq $code) { $code = 0 }
    $sw.Stop()

    Add-Content -LiteralPath $LogPath -Value $output
    Add-Content -LiteralPath $LogPath -Value "EXIT_CODE=$code"
    Add-Content -LiteralPath $LogPath -Value "ELAPSED_MS=$($sw.ElapsedMilliseconds)"

    $running = $null
    $result = $null
    $m = [regex]::Match($output, 'running (\d+) tests?')
    if ($m.Success) { $running = [int]$m.Groups[1].Value }
    $r = [regex]::Match($output, 'test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored')
    if ($r.Success) { $result = "$($r.Groups[1].Value): $($r.Groups[2].Value) passed; $($r.Groups[3].Value) failed; $($r.Groups[4].Value) ignored" }

    $entryObj = [ordered]@{
        case_id   = $CaseId
        feature   = $Feature
        command   = $cmd
        exit_code = $code
        elapsed_ms = $sw.ElapsedMilliseconds
        running   = $running
        result    = $result
    }
    if ($note) { $entryObj.note = $note }
    ($entryObj | ConvertTo-Json -Compress) | Add-Content -LiteralPath $SummaryJsonl

    $cmdObj = [ordered]@{
        command   = $cmd
        exit_code = $code
        timestamp = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        feature   = $Feature
        worker    = 'w3'
        case_id   = $CaseId
    }
    if ($note) { $cmdObj.note = $note }
    ($cmdObj | ConvertTo-Json -Compress) | Add-Content -LiteralPath $CommandsJsonl

    Write-Output "[$CaseId] exit=$code running=$running result=$result :: $cmd"
}

$targets = if ($Case -eq 'ALL') { $Cases.Keys } else { @($Case) }
foreach ($caseId in $targets) {
    if (-not $Cases.Contains($caseId)) { Write-Output "unknown case: $caseId"; continue }
    $def = $Cases[$caseId]
    $logPath = Join-Path $EvidenceDir $def.Log
    Add-Content -LiteralPath $logPath -Value "== $caseId feature $($def.Feature) =="
    Add-Content -LiteralPath $logPath -Value $Header
    Add-Content -LiteralPath $logPath -Value ''
    foreach ($entry in $def.Commands) {
        Run-OneCommand -CaseId $caseId -Feature $def.Feature -LogPath $logPath -Entry $entry
    }
    Write-Output "[$caseId] evidence -> $logPath"
}
Write-Output 'DONE'
