<#
.SYNOPSIS
    Run the performance benchmark one configuration per OS process.

.DESCRIPTION
    Each Laya checkpoint is a separate CUDA context with its own weights. Running
    several in one process leaves VRAM occupied, and the next configuration then
    thrashes: measured 7766/8151 MiB used with a p50 of 1611 ms that was OOM
    overhead, not a property of the model. One process per config makes the
    numbers mean what they say.

.EXAMPLE
    .\tools\run-perf-sequential.ps1 -Measure 40
#>
[CmdletBinding()]
param(
    [int] $Measure = 40,
    [string[]] $Configs = @('laya-english', 'laya-multilingual', 'laya-typed-decisions', 'deem'),
    [switch] $Help
)

$ErrorActionPreference = 'Stop'
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Root = Split-Path -Parent $ScriptDir
if ($Help) { Get-Help $MyInvocation.MyCommand.Path; exit 0 }

$py = Join-Path $Root '.venv\Scripts\python.exe'
$runner = Join-Path $Root 'benchmarks\performance\run_performance.py'
$env:PYTHONIOENCODING = 'utf-8'

# Map config name -> the argument run_performance.py expects.
$argsFor = @{
    'laya-english'         = @('laya-english')
    'laya-multilingual'    = @('laya-multilingual')
    'laya-typed-decisions' = @('laya-typed-decisions')
    'deem'                 = @('deem')
}

# run_performance.py selects by group, so single-checkpoint runs need the
# checkpoint filter it exposes via argv[3].
$ckFilter = @{
    'laya-english'         = 'english'
    'laya-multilingual'    = 'multilingual'
    'laya-typed-decisions' = 'typed-decisions'
}

$logDir = Join-Path $Root 'logs'
$stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
$log = Join-Path $logDir "perf-seq-$stamp.log"

function Say($m) {
    $line = '{0} {1}' -f (Get-Date).ToString('HH:mm:ss'), $m
    Write-Output $line
    Add-Content -LiteralPath $log -Value $line -Encoding UTF8
}

$deemServer = $null
$startedDeem = $false

foreach ($c in $Configs) {
    Say "=== $c ==="
    Say ("gpu before: " + (nvidia-smi --query-gpu=memory.used,memory.total --format=csv,noheader))

    if ($c -eq 'deem') {
        # The Deem candidate talks to llama-server over HTTP.
        $exe = Join-Path $Root 'vendor\llama-cuda\llama-server.exe'
        if (-not (Test-Path $exe)) { Say "llama-server missing; skipping Deem" 'WARN'; continue }
        $deemServer = & $Root\tools\spawn-detached.ps1 -File $exe -ArgumentList @(
            '-m', (Join-Path $Root 'models\deem-9b-v1-Q4_K_M.gguf'),
            '-ngl', '99', '--port', '8321', '--host', '127.0.0.1', '-c', '4096',
            '-fa', 'on', '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0'
        ) -LogDir $logDir -Tag 'llamadeem'
        $startedDeem = $true
        Say "llama-server spawned"
        Start-Sleep -Seconds 60
        try { Say ("health: " + (Invoke-WebRequest 'http://127.0.0.1:8321/health' -UseBasicParsing -TimeoutSec 15).Content) }
        catch { Say "llama-server did not come up" 'WARN' }
        $ErrorActionPreference = 'Continue'
        & $py $runner deem $Measure 2>&1 | ForEach-Object { Say "  $_" }
        $ErrorActionPreference = 'Stop'
    }
    else {
        # A native command writing to stderr makes PowerShell raise
        # NativeCommandError under ErrorActionPreference=Stop, which killed the
        # whole sequence on the first warning line. Warnings are expected here.
        $ErrorActionPreference = 'Continue'
        & $py $runner laya-single $Measure $ckFilter[$c] 2>&1 | ForEach-Object { Say "  $_" }
        $ErrorActionPreference = 'Stop'
    }

    Say ("gpu after:  " + (nvidia-smi --query-gpu=memory.used,memory.total --format=csv,noheader))
    Start-Sleep -Seconds 8
}

if ($startedDeem) {
    Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue | Stop-Process -Force
    Say "llama-server stopped"
}

Say "done -> $log"