<#
.SYNOPSIS
    One-round llama-server tuning sweep for the locked Deem engine.

.DESCRIPTION
    Starts `llama-server` once per configuration (one process at a time — VRAM
    from a stopped server is only released when the process exits), runs
    `v2/tune_perf_v2.py` against it, stops it, and finally renders the summary
    with `v2/summarize_tuning.py`.

    Every configuration keeps the validated Deem readout contract fixed
    (Q4_K_M GGUF, n_predict=1, n_probs=999, one prefill per question) and varies
    only launch flags: slots, total context, threads, flash attention, KV cache
    type. This is a tuning round, not the quality benchmark.

    Outputs land in `decision-model-benchmark/tuning/<yyyyMMdd-HHmmss>/`:
      *.json              per-config measurements
      logs/*.stdout|stderr.log
      model.json          model path, size and SHA-256
      summary.json/.md    rendered by summarize_tuning.py

.PARAMETER Only
    Comma-separated config ids to run instead of the full list.

.EXAMPLE
    .\tools\tune-llama-server.ps1
    .\tools\tune-llama-server.ps1 -Only slots4-c16384-t12,slots1-c4096-t12
#>
param(
    [string]$Only = '',
    [int]$Port = 8322,
    [int]$MainSamples = 200,
    [int]$ConcSamples = 200,
    [int]$LongSamples = 50,
    [string]$RunDir = '',
    [string]$Python = ''
)

$ErrorActionPreference = 'Stop'
$DbRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$ServerExe = Join-Path $DbRoot 'vendor\llama-cuda\llama-server.exe'
$ModelPath = Join-Path $DbRoot 'models\deem-9b-v1-Q4_K_M.gguf'
if (-not $Python) {
    $VenvPython = Join-Path $DbRoot '.venv\Scripts\python.exe'
    $Python = if (Test-Path -LiteralPath $VenvPython) { $VenvPython } else { 'python' }
}
if (-not (Test-Path -LiteralPath $ServerExe)) { throw "llama-server not found: $ServerExe" }
if (-not (Test-Path -LiteralPath $ModelPath)) { throw "model not found: $ModelPath" }

if ($RunDir) {
    New-Item -ItemType Directory -Path $RunDir -Force | Out-Null
    $RunDir = (Resolve-Path -LiteralPath $RunDir).Path
} else {
    $RunDir = Join-Path $DbRoot ('tuning\' + (Get-Date).ToString('yyyyMMdd-HHmmss'))
}
$LogDir = Join-Path $RunDir 'logs'
New-Item -ItemType Directory -Path $LogDir -Force | Out-Null
$RunDir = (Resolve-Path -LiteralPath $RunDir).Path
$Url = "http://127.0.0.1:$Port"

$SharedArgs = @('-m', $ModelPath, '-ngl', '99', '--host', '127.0.0.1', '--port', "$Port")
$Configs = @(
    @{ id = 'slots1-c4096-t12';       args = @('-np', '1', '-c', '4096',  '--threads', '12', '--threads-batch', '12', '-fa', 'on',  '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0') },
    @{ id = 'slots2-c8192-t12';       args = @('-np', '2', '-c', '8192',  '--threads', '12', '--threads-batch', '12', '-fa', 'on',  '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0') },
    @{ id = 'slots4-c16384-t12';      args = @('-np', '4', '-c', '16384', '--threads', '12', '--threads-batch', '12', '-fa', 'on',  '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0') },
    @{ id = 'slots4-c16384-t8';       args = @('-np', '4', '-c', '16384', '--threads', '8',  '--threads-batch', '8',  '-fa', 'on',  '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0') },
    @{ id = 'slots4-c16384-t16';      args = @('-np', '4', '-c', '16384', '--threads', '16', '--threads-batch', '16', '-fa', 'on',  '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0') },
    # quantized V cache requires flash attention, so FA-off is measured with the
    # f16 KV cache (the first sweep run proved the q8_0 combination cannot start).
    @{ id = 'slots1-c4096-t12-faoff-f16'; args = @('-np', '1', '-c', '4096',  '--threads', '12', '--threads-batch', '12', '-fa', 'off', '--cache-type-k', 'f16',  '--cache-type-v', 'f16') },
    @{ id = 'slots1-c4096-t12-kvf16'; args = @('-np', '1', '-c', '4096',  '--threads', '12', '--threads-batch', '12', '-fa', 'on',  '--cache-type-k', 'f16',  '--cache-type-v', 'f16') },
    @{ id = 'slots4-c8192-t12';       args = @('-np', '4', '-c', '8192',  '--threads', '12', '--threads-batch', '12', '-fa', 'on',  '--cache-type-k', 'q8_0', '--cache-type-v', 'q8_0') }
)
if ($Only) {
    $wanted = $Only.Split(',') | ForEach-Object { $_.Trim() } | Where-Object { $_ }
    $Configs = @($Configs | Where-Object { $wanted -contains $_.id })
    if (-not $Configs) { throw "no config matched -Only '$Only'" }
}

if (Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue) {
    throw 'a llama-server process is already running; refusing to contend for the GPU'
}
try {
    $null = Invoke-RestMethod -Uri "$Url/health" -TimeoutSec 2
    throw "port $Port already answers /health; refusing to fight over it"
} catch {
    if ($_.Exception.Message -like "port $Port already*") { throw }
}

Write-Host "tuning run: $RunDir"
Write-Host "python: $Python"
$modelHash = (Get-FileHash -LiteralPath $ModelPath -Algorithm SHA256).Hash
$modelInfo = @{
    path = $ModelPath
    size_bytes = (Get-Item -LiteralPath $ModelPath).Length
    sha256 = $modelHash.ToLowerInvariant()
} | ConvertTo-Json
[IO.File]::WriteAllText((Join-Path $RunDir 'model-info.json'), $modelInfo)

function Wait-VramReleased {
    param([int]$CeilingMiB = 2600, [int]$TimeoutSeconds = 90)
    $until = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    while ([DateTime]::UtcNow -lt $until) {
        $used = [int](nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits)
        if ($used -le $CeilingMiB) { return $used }
        Start-Sleep -Seconds 2
    }
    return $null
}

$results = @()
foreach ($config in $Configs) {
    $id = $config.id
    $outFile = Join-Path $RunDir "$id.json"
    Write-Host ""
    Write-Host "=== $id ==="
    $argsList = $SharedArgs + $config.args
    $stdout = Join-Path $LogDir "$id.stdout.log"
    $stderr = Join-Path $LogDir "$id.stderr.log"
    $started = [DateTime]::UtcNow
    $proc = Start-Process -FilePath $ServerExe -ArgumentList $argsList `
        -WorkingDirectory (Split-Path $ServerExe) -WindowStyle Hidden -PassThru `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    try {
        $healthy = $false
        $until = [DateTime]::UtcNow.AddSeconds(600)
        while ([DateTime]::UtcNow -lt $until) {
            if ($proc.HasExited) { throw "server exited early (code $($proc.ExitCode)); see $stderr" }
            try {
                $null = Invoke-RestMethod -Uri "$Url/health" -TimeoutSec 4
                $healthy = $true
                break
            } catch { }
            Start-Sleep -Milliseconds 1000
        }
        if (-not $healthy) { throw 'server did not become healthy within 600s' }
        $startupS = [Math]::Round(([DateTime]::UtcNow - $started).TotalSeconds, 3)
        Write-Host "startup ${startupS}s"
        $argsFile = Join-Path $RunDir "$id.server-args.json"
        [IO.File]::WriteAllText($argsFile, (ConvertTo-Json -Compress -InputObject @($argsList)))
        & $Python (Join-Path $DbRoot 'v2\tune_perf_v2.py') --base-url $Url --config-id $id `
            --server-args-file $argsFile --startup-s $startupS --out $outFile `
            --main-samples $MainSamples --conc-samples $ConcSamples --long-samples $LongSamples
        if ($LASTEXITCODE -ne 0) { throw "tune_perf_v2.py exited $LASTEXITCODE" }
        $results += [pscustomobject]@{ id = $id; status = 'OK'; startup_s = $startupS }
    } catch {
        Write-Warning "$id failed: $($_.Exception.Message)"
        $results += [pscustomobject]@{ id = $id; status = "FAILED: $($_.Exception.Message)" }
    } finally {
        if (-not $proc.HasExited) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
            $null = $proc.WaitForExit(30000)
        }
        $released = Wait-VramReleased
        Write-Host "VRAM after release: $(if ($null -eq $released) { 'not observed' } else { "$released MiB" })"
        Start-Sleep -Seconds 3
    }
}

Write-Host ""
Write-Host '=== summary ==='
& $Python (Join-Path $DbRoot 'v2\summarize_tuning.py') $RunDir
$results | Format-Table -AutoSize | Out-String | Write-Host
Write-Host "done: $RunDir"
