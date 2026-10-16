<#
.SYNOPSIS
    Start the locked local decision engine: `llama-server` serving Deem-9B-v1 Q4_K_M.

.DESCRIPTION
    The WindAgent desktop app talks to this process over loopback
    (`WIND_DECISION_BASE_URL`, default `http://127.0.0.1:8080`). The defaults
    below are the configuration the decision-model tuning sweep measured
    (decision-model-benchmark/tuning): 4 parallel slots, 16384 total context
    (4096 per slot — the largest state the benchmark exercises), flash
    attention on, q8_0 KV cache, 12/12 threads.

    Run it in the foreground (a console window is the honest supervision
    story today); for autostart, point a Windows Task Scheduler task at this
    script.

.PARAMETER LlamaServer
    Path to llama-server.exe (llama.cpp build b11570 or newer, CUDA build).

.PARAMETER Model
    Path to the Deem-9B-v1 Q4_K_M GGUF.

.PARAMETER Port
    Loopback port. Keep it in sync with WIND_DECISION_BASE_URL.

.EXAMPLE
    .\start-llama-server.ps1 -LlamaServer C:\llama\llama-server.exe `
        -Model D:\models\deem-9b-v1-Q4_K_M.gguf
#>
param(
    [Parameter(Mandatory = $true)][string] $LlamaServer,
    [Parameter(Mandatory = $true)][string] $Model,
    [int] $Port = 8080,
    [int] $Slots = 4,
    [int] $Context = 16384,
    [int] $GpuLayers = 99,
    [int] $Threads = 12,
    [int] $ThreadsBatch = 12,
    [ValidateSet('on', 'off')][string] $FlashAttention = 'on',
    [ValidateSet('q8_0', 'f16')][string] $CacheTypeK = 'q8_0',
    [ValidateSet('q8_0', 'f16')][string] $CacheTypeV = 'q8_0'
)

$ErrorActionPreference = 'Stop'
if (-not (Test-Path -LiteralPath $LlamaServer)) { throw "llama-server not found: $LlamaServer" }
if (-not (Test-Path -LiteralPath $Model)) { throw "model not found: $Model" }
if ($Context % $Slots -ne 0) {
    Write-Warning "context $Context is not a multiple of slots $Slots; per-slot context will be uneven"
}

$serverPath = (Resolve-Path -LiteralPath $LlamaServer).Path
$modelPath = (Resolve-Path -LiteralPath $Model).Path
$serverArgs = @(
    '-m', $modelPath, '-ngl', "$GpuLayers", '--host', '127.0.0.1', '--port', "$Port",
    '-c', "$Context", '-np', "$Slots", '-fa', $FlashAttention,
    '--cache-type-k', $CacheTypeK, '--cache-type-v', $CacheTypeV,
    '--threads', "$Threads", '--threads-batch', "$ThreadsBatch"
)

Write-Host "per-slot context: $([int]($Context / $Slots)) tokens"
Write-Host "endpoint: http://127.0.0.1:$Port"
Write-Host "starting: $serverPath $($serverArgs -join ' ')"
& $serverPath @serverArgs
