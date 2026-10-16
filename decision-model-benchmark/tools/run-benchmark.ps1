<#
.SYNOPSIS
    Run the whole decision-model benchmark on this machine.

.DESCRIPTION
    Order matters and is enforced:
      1. dataset   - regenerate cases.jsonl (ground truth is constructed, not sampled)
      2. quality   - every configuration against the labelled dataset
      3. parity    - Deem llama.cpp vs the official BF16 reference
      4. perf      - latency / throughput / VRAM, models run sequentially
      5. rust      - unit tests for the orchestration layer + overhead measurement

    Nothing here fabricates a number. Each step writes its raw JSON so a claim
    in the report can be traced to the file that produced it.

.EXAMPLE
    .\tools\run-benchmark.ps1
    .\tools\run-benchmark.ps1 -Stages dataset,quality
    .\tools\run-benchmark.ps1 -Help
#>
[CmdletBinding()]
param(
    [ValidateSet('all', 'dataset', 'quality', 'parity', 'perf', 'rust')]
    [string[]] $Stages = @('all'),

    [int] $Measure = 40,

    [string] $Python = $null,

    [switch] $Help
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $ScriptDir
$LogDir = Join-Path $Root 'logs'
New-Item -ItemType Directory -Path $LogDir -Force | Out-Null
$Stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
$LogPath = Join-Path $LogDir "benchmark-$Stamp.log"

function Write-Log {
    param([string] $Message, [string] $Level = 'INFO')
    $line = '{0} [{1}] {2}' -f (Get-Date).ToString('HH:mm:ss'), $Level, $Message
    Write-Output $line
    Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
}

if ($Help) {
    Get-Help $MyInvocation.MyCommand.Path
    exit 0
}

if ($Stages -contains 'all') { $Stages = @('dataset', 'quality', 'parity', 'perf', 'rust') }

# --- prerequisites -------------------------------------------------------
$venvPy = Join-Path $Root '.venv\Scripts\python.exe'
if (-not $Python) {
    if (Test-Path $venvPy) { $Python = $venvPy }
    else { $Python = (Get-Command python -ErrorAction Stop).Source }
}
$env:PYTHONIOENCODING = 'utf-8'

Write-Log "python: $Python"
& $Python --version 2>&1 | ForEach-Object { Write-Log "  $_" }

$models = Join-Path $Root 'models'
$required = @(
    (Join-Path $models 'deem-9b-v1-Q4_K_M.gguf'),
    (Join-Path $models 'deem-9b-v1-bf16\model.safetensors'),
    (Join-Path $models 'laya-english\model.safetensors'),
    (Join-Path $models 'laya-multilingual\model.safetensors'),
    (Join-Path $models 'laya-typed-decisions\model.safetensors')
)
$missing = $required | Where-Object { -not (Test-Path $_) }
if ($missing) {
    Write-Log "MISSING models:" 'ERROR'
    $missing | ForEach-Object { Write-Log "  $_" 'ERROR' }
    Write-Log "run .\tools\download-models.ps1 first" 'ERROR'
    exit 1
}
Write-Log "all model files present"

$llamaServer = Join-Path $Root 'vendor\llama-cuda\llama-server.exe'
$llamaExe = Test-Path $llamaServer

$failures = @()

function Invoke-Stage {
    param([string] $Name, [scriptblock] $Action)
    Write-Log "=== $Name ==="
    $sw = [Diagnostics.Stopwatch]::StartNew()
    try {
        & $Action
        if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) { throw "exit code $LASTEXITCODE" }
        Write-Log "$Name OK in $([math]::Round($sw.Elapsed.TotalSeconds,1))s"
    } catch {
        Write-Log "$Name FAILED: $($_.Exception.Message)" 'ERROR'
        $script:failures += $Name
    }
}

if ($Stages -contains 'dataset') {
    Invoke-Stage 'dataset' {
        & $Python (Join-Path $Root 'benchmarks\datasets\build_dataset.py') 2>&1 |
            ForEach-Object { Write-Log "  $_" }
    }
}

if ($Stages -contains 'quality') {
    Invoke-Stage 'quality' {
        & $Python (Join-Path $Root 'benchmarks\quality\run_quality.py') all 2>&1 |
            Where-Object { $_ -match 'acc=|FAILED' } | ForEach-Object { Write-Log "  $_" }
    }
}

if ($Stages -contains 'parity') {
    if ($llamaExe) {
        Write-Log "starting llama-server for the parity stage"
        $proc = Start-Process -FilePath $llamaServer -PassThru -WindowStyle Hidden `
            -ArgumentList @('-m', (Join-Path $models 'deem-9b-v1-Q4_K_M.gguf'),
                '-ngl', '99', '--port', '8321', '--host', '127.0.0.1', '-c', '4096')
        Start-Sleep -Seconds 60
        Invoke-Stage 'parity' {
            & $Python (Join-Path $Root 'runtimes\deem\smoke_deem.py') 2>&1 |
                Where-Object { $_ -match 'ok |FLIP|flips|max_abs' } | ForEach-Object { Write-Log "  $_" }
        }
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    } else {
        Write-Log "llama-server not found; run .\tools\download-models.ps1 or re-extract vendor\llama-cuda" 'ERROR'
        $failures += 'parity'
    }
}

if ($Stages -contains 'perf') {
    Invoke-Stage 'perf' {
        & $Python (Join-Path $Root 'benchmarks\performance\run_performance.py') all $Measure 2>&1 |
            Where-Object { $_ -match '^===|p50=|dec/s|conc=' } | ForEach-Object { Write-Log "  $_" }
    }
}

if ($Stages -contains 'rust') {
    Invoke-Stage 'rust-tests' {
        & cargo test --manifest-path (Join-Path $Root 'rust-runtime\Cargo.toml') 2>&1 |
            Where-Object { $_ -match 'test result|running \d+ tests' } | ForEach-Object { Write-Log "  $_" }
    }
    Invoke-Stage 'rust-overhead' {
        & cargo run --release --manifest-path (Join-Path $Root 'rust-runtime\Cargo.toml') `
            --bin overhead 2>&1 | Where-Object { $_ -match '\d+\s+\d+\s+\d' } | ForEach-Object { Write-Log "  $_" }
    }
}

Write-Log ''
if ($failures.Count -gt 0) {
    Write-Log "FAILED stages: $($failures -join ', ')" 'ERROR'
    Write-Log "log: $LogPath"
    exit 1
}
Write-Log "all requested stages completed"
Write-Log "log: $LogPath"
exit 0