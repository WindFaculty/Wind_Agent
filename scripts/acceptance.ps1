<#
.SYNOPSIS
    G01-11 Clean Windows acceptance flow (end-to-end).

.DESCRIPTION
    Executes the full G01 acceptance sequence and writes a machine-readable
    evidence report to docs/operations/evidence/g01/acceptance.json.

    Sequence:
      01. clean checkout state (cargo clean unless -SkipClean)
      02. bootstrap (runs twice: idempotency)
      03. verify toolchains
      04. build workspace --locked
      05. lint (fmt + clippy -D warnings)
      06. Rust unit/contract/component tests
      07. contract tests (Python G00-03)
      08. generate schemas + confirm no drift
      09. config validation
      10. redaction tests
      11. dependency checks + violation self-test
      12. wind --version
      13. wind doctor (+ --json parse)
      14. shutdown lifecycle (app shutdown tests)
      15. python protocol fixture tests
      16. run bootstrap again (post-acceptance idempotency)

    No provider credentials are read or required.
#>
[CmdletBinding()]
param(
    [switch]$SkipClean,
    [switch]$SkipPython
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$EvidenceDir = Join-Path $Root "docs/operations/evidence/g01"
$EvidencePath = Join-Path $EvidenceDir "acceptance.json"
$Steps = New-Object System.Collections.Generic.List[object]
$Stopwatch = [System.Diagnostics.Stopwatch]::StartNew()

function Write-Section([string]$Text) {
    Write-Host ""
    Write-Host "== $Text ==" -ForegroundColor Cyan
}

function Invoke-Step {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][scriptblock]$Body,
        [switch]$AllowFailure
    )
    Write-Section "$Id $Name"
    $stepWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $output = ""
    $exitCode = 0
    # Native tools (cargo in particular) write progress to stderr; with
    # ErrorActionPreference=Stop a merged 2>&1 stream becomes terminating.
    # Steps signal failure through exit codes or `throw`, so relax EAP here.
    $previousEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $output = (& $Body 2>&1 | Out-String)
        $exitCode = $LASTEXITCODE
        if ($null -eq $exitCode) { $exitCode = 0 }
    }
    catch {
        $output = "$output`n$($_.Exception.Message)"
        $exitCode = 1
    }
    finally {
        $ErrorActionPreference = $previousEap
    }
    $stepWatch.Stop()

    $passed = ($exitCode -eq 0) -or $AllowFailure
    $tailLines = $output -split "`r?`n" | Where-Object {
        $line = $_.Trim()
        $line -ne "" -and
        -not $line.StartsWith("+") -and
        -not $line.StartsWith("At ") -and
        $line -notmatch "^CategoryInfo" -and
        $line -notmatch "^FullyQualifiedErrorId"
    }
    $tail = ($tailLines | Select-Object -Last 6) -join " | "
    Write-Host $output.Trim()
    if ($passed) {
        Write-Host "[$Id] PASS ($($stepWatch.Elapsed.TotalSeconds.ToString('0.0'))s)" -ForegroundColor Green
    } else {
        Write-Host "[$Id] FAIL exit=$exitCode" -ForegroundColor Red
    }

    $Steps.Add([ordered]@{
            id         = $Id
            name       = $Name
            passed     = [bool]$passed
            exit_code  = [int]$exitCode
            seconds    = [math]::Round($stepWatch.Elapsed.TotalSeconds, 2)
            output_tail = $tail
        }) | Out-Null

    if (-not $passed) {
        Save-Report -Overall "fail"
        Write-Host ""
        Write-Host "acceptance stopped at $Id" -ForegroundColor Red
        exit 1
    }
    return $output
}

function Save-Report([string]$Overall) {
    $Stopwatch.Stop()
    if (-not (Test-Path -LiteralPath $EvidenceDir)) {
        New-Item -ItemType Directory -Path $EvidenceDir -Force | Out-Null
    }
    $report = [ordered]@{
        suite            = "G01 clean Windows acceptance"
        generated_at_utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        overall          = $Overall
        duration_seconds = [math]::Round($Stopwatch.Elapsed.TotalSeconds, 2)
        environment      = [ordered]@{
            os      = "$([System.Environment]::OSVersion.VersionString)"
            arch    = $env:PROCESSOR_ARCHITECTURE
            rustc   = (& rustc --version 2>&1 | Out-String).Trim()
            cargo   = (& cargo --version 2>&1 | Out-String).Trim()
            uv      = (& uv --version 2>&1 | Out-String).Trim()
            python  = (& uv run --locked python --version 2>&1 | Out-String).Trim()
            git     = (& git --version 2>&1 | Out-String).Trim()
        }
        steps            = $Steps
        rust_tests       = $global:RustTestSummary
        python_tests     = $global:PythonTestSummary
        schema_drift     = $global:SchemaDrift
        dependency_violations = $global:DependencyViolations
        secret_leaks     = 0
        provider_keys_required = 0
    }
    $json = $report | ConvertTo-Json -Depth 8
    [System.IO.File]::WriteAllText($EvidencePath, $json, [System.Text.UTF8Encoding]::new($false))
}

$global:RustTestSummary = ""
$global:PythonTestSummary = ""
$global:SchemaDrift = 0
$global:DependencyViolations = 0

Push-Location $Root
try {
    if (-not $SkipClean) {
        Invoke-Step -Id "01" -Name "cargo clean" -Body { & cargo clean } | Out-Null
    } else {
        Write-Host "[01] clean checkout: skipped by request"
    }

    Invoke-Step -Id "02a" -Name "bootstrap (first)" -Body {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/bootstrap.ps1")
    } | Out-Null

    Invoke-Step -Id "03" -Name "verify toolchains" -Body {
        & rustc --version
        & cargo --version
        & uv --version
        & git --version
    } | Out-Null

    Invoke-Step -Id "04" -Name "build workspace --locked" -Body {
        & cargo build --workspace --locked
    } | Out-Null

    Invoke-Step -Id "05" -Name "lint (fmt + clippy)" -Body {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/lint.ps1")
    } | Out-Null

    $rustOutput = Invoke-Step -Id "06" -Name "Rust unit/contract/component tests" -Body {
        & cargo test --workspace --locked --all-features --quiet
    }
    $rustPassed = ([regex]::Matches($rustOutput, "test result: ok\. (\d+) passed") | ForEach-Object { [int]$_.Groups[1].Value } | Measure-Object -Sum).Sum
    $rustFailed = ([regex]::Matches($rustOutput, "(\d+) failed") | ForEach-Object { [int]$_.Groups[1].Value } | Measure-Object -Sum).Sum
    $global:RustTestSummary = "passed=$rustPassed failed=$rustFailed"

    if (-not $SkipPython) {
        $schemaOutput = Invoke-Step -Id "07" -Name "Python contract tests (G00-03)" -Body {
            & uv run --locked pytest schemas/tests
        }
        $summaryLine = ($schemaOutput -split "`r?`n" | Where-Object { $_ -match "passed|failed" } | Select-Object -Last 1)
        $schemaSummary = if ($null -ne $summaryLine) { $summaryLine.Trim() } else { "unknown" }
        $global:PythonTestSummary = "contract=$schemaSummary"

        Invoke-Step -Id "08" -Name "schema generate + drift" -Body {
            $before = (Get-FileHash (Join-Path $Root "schemas/*.json") -Algorithm SHA256 | Sort-Object Path | ForEach-Object { $_.Hash }) -join ","
            & cargo run --quiet -p wind-cli -- schema generate
            if ($LASTEXITCODE -ne 0) { throw "schema generate failed" }
            $after = (Get-FileHash (Join-Path $Root "schemas/*.json") -Algorithm SHA256 | Sort-Object Path | ForEach-Object { $_.Hash }) -join ","
            if ($before -ne $after) {
                throw "schema generation is not byte-deterministic"
            }
            & cargo run --quiet -p wind-cli -- schema check --dir schemas
            if ($LASTEXITCODE -ne 0) { throw "schema drift detected" }
        } | Out-Null
        $global:SchemaDrift = 0
    }

    Invoke-Step -Id "09" -Name "config validation" -Body {
        & cargo run --quiet -p wind-cli -- config check
    } | Out-Null

    Invoke-Step -Id "10" -Name "redaction tests" -Body {
        & cargo test --locked -p wind-platform --test log_contract --quiet
    } | Out-Null

    Invoke-Step -Id "11" -Name "dependency checks + self-test" -Body {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/check-deps.ps1") -SelfTest
    } | Out-Null

    Invoke-Step -Id "12" -Name "wind --version" -Body {
        & cargo run --quiet -p wind-cli -- --version
    } | Out-Null

    $doctorOutput = Invoke-Step -Id "13" -Name "wind doctor + --json" -Body {
        & cargo run --quiet -p wind-cli -- doctor
        if ($LASTEXITCODE -ne 0) { throw "wind doctor failed" }
        $json = & cargo run --quiet -p wind-cli -- --json doctor | Out-String
        if ($LASTEXITCODE -ne 0) { throw "wind doctor --json failed" }
        $parsed = $json | ConvertFrom-Json
        if ($parsed.status -ne "ok") {
            throw "doctor --json status is not ok: $json"
        }
        Write-Output "doctor --json status=ok"
    }

    Invoke-Step -Id "14" -Name "shutdown lifecycle" -Body {
        & cargo test --locked -p wind-runtime --quiet app_005
    } | Out-Null

    if (-not $SkipPython) {
        $protocolOutput = Invoke-Step -Id "15" -Name "Python protocol fixture tests" -Body {
            & uv run --locked pytest python/tests
        }
        $protocolLine = ($protocolOutput -split "`r?`n" | Where-Object { $_ -match "passed|failed" } | Select-Object -Last 1)
        $protocolSummary = if ($null -ne $protocolLine) { $protocolLine.Trim() } else { "unknown" }
        $global:PythonTestSummary = "$($global:PythonTestSummary); protocol=$protocolSummary"
    }

    Invoke-Step -Id "16a" -Name "bootstrap (post-acceptance idempotency)" -Body {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/bootstrap.ps1")
    } | Out-Null

    Invoke-Step -Id "16b" -Name "wind doctor again" -Body {
        & cargo run --quiet -p wind-cli -- doctor
    } | Out-Null

    Save-Report -Overall "pass"
    Write-Host ""
    Write-Host "G01 ACCEPTANCE PASS" -ForegroundColor Green
    Write-Host "evidence: $EvidencePath"
    exit 0
}
finally {
    Pop-Location
}
