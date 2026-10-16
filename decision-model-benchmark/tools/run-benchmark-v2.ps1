param(
    [ValidateSet('all','environment','dataset','quality','performance','stress','parity','verify','report')]
    [string]$Phase = 'all',
    [string]$RunId = '',
    [string]$Python = ''
)

$ErrorActionPreference = 'Stop'
$DbRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$RepoRoot = (Resolve-Path (Join-Path $DbRoot '..')).Path
$V2 = Join-Path $DbRoot 'v2'
$ServerExe = Join-Path $DbRoot 'vendor\llama-cuda\llama-server.exe'
$ModelPath = Join-Path $DbRoot 'models\deem-9b-v1-Q4_K_M.gguf'
$RunsRoot = Join-Path $DbRoot 'results\benchmark-v2\runs'
if (-not $Python) {
    $VenvPython = Join-Path $DbRoot '.venv\Scripts\python.exe'
    $Python = if (Test-Path -LiteralPath $VenvPython) { $VenvPython } else { 'python' }
}
if (-not $RunId) { $RunId = (Get-Date).ToUniversalTime().ToString('yyyyMMddTHHmmssZ') + '-deem-q4km' }
if ([IO.Path]::IsPathRooted($RunId)) { $RunDir = [IO.Path]::GetFullPath($RunId) }
else { $RunDir = Join-Path $RunsRoot $RunId }
New-Item -ItemType Directory -Path $RunDir -Force | Out-Null
$RunDir = (Resolve-Path -LiteralPath $RunDir).Path
$BaseUrl = 'http://127.0.0.1:8321'
$script:ServerState = $null
$script:PhaseErrors = @()

function Invoke-Python {
    param([string[]]$Arguments, [int[]]$AllowedExitCodes = @(0))
    & $Python @Arguments
    $code = $LASTEXITCODE
    $script:LastPythonExitCode = $code
    if ($AllowedExitCodes -notcontains $code) {
        throw "Python command failed ($code): $($Arguments -join ' ')"
    }
    return $code
}

function Wait-DeemServer {
    param([System.Diagnostics.Process]$Process, [string]$Url, [int]$TimeoutSeconds = 360)
    $until = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    while ([DateTime]::UtcNow -lt $until) {
        if ($Process.HasExited) {
            throw "llama-server exited early with code $($Process.ExitCode); inspect $($script:ServerState.Stderr)"
        }
        try {
            $response = Invoke-RestMethod -Uri "$Url/health" -TimeoutSec 4
            if ($null -ne $response) { return }
        } catch { }
        Start-Sleep -Milliseconds 1000
    }
    throw "llama-server did not become healthy within $TimeoutSeconds seconds; inspect $($script:ServerState.Stderr)"
}

function Start-DeemServer {
    param([int]$Slots = 1, [int]$Port = 8321, [string]$Purpose = 'run', [int]$GpuLayers = 99)
    $url = "http://127.0.0.1:$Port"
    try {
        $null = Invoke-RestMethod -Uri "$url/health" -TimeoutSec 2
        throw "port $Port already serves a model whose process this run did not start"
    } catch {
        if ($_.Exception.Message -like 'port * already serves*') { throw }
    }
    $logs = Join-Path $RunDir 'logs'
    $configs = Join-Path $RunDir 'configs'
    New-Item -ItemType Directory -Path $logs,$configs -Force | Out-Null
    $stem = "server-$Purpose-slots$Slots-port$Port"
    $stdout = Join-Path $logs "$stem.stdout.log"
    $stderr = Join-Path $logs "$stem.stderr.log"
    $config = Join-Path $configs "$stem.json"
    if ((Test-Path -LiteralPath $stdout) -or (Test-Path -LiteralPath $stderr) -or
        (Test-Path -LiteralPath $config)) {
        throw "refusing to overwrite prior server evidence for $stem"
    }
    $args = @('-m', $ModelPath, '-ngl', "$GpuLayers", '--host', '127.0.0.1', '--port', "$Port",
              '-c', '4096', '-np', "$Slots", '-fa', 'on', '--cache-type-k', 'q8_0',
              '--cache-type-v', 'q8_0', '--threads', '12', '--threads-batch', '12')
    $started = [DateTime]::UtcNow
    $proc = Start-Process -FilePath $ServerExe -ArgumentList $args -WorkingDirectory (Split-Path $ServerExe) `
        -WindowStyle Hidden -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $script:ServerState = [pscustomobject]@{ Process=$proc; Url=$url; Port=$Port; Slots=$Slots;
        Started=$started; Stdout=$stdout; Stderr=$stderr; Config=$config }
    $configObject = [ordered]@{ purpose=$Purpose; pid=$proc.Id; started_at_utc=$started.ToString('o');
        base_url=$url; model_path=$ModelPath; args=$args; gpu_layers_requested=$GpuLayers;
        threads=12; context_size=4096; parallel_slots=$Slots; flash_attention='on';
        cache_type_k='q8_0'; cache_type_v='q8_0'; stdout_log=$stdout; stderr_log=$stderr }
    $configObject | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $config -Encoding utf8
    Wait-DeemServer -Process $proc -Url $url
    $props = Invoke-RestMethod -Uri "$url/props" -TimeoutSec 20
    if ($props.model_path -and [IO.Path]::GetFileName([string]$props.model_path) -ne [IO.Path]::GetFileName($ModelPath)) {
        throw "server model path does not match requested GGUF: $($props.model_path)"
    }
    $script:ServerState | Add-Member -NotePropertyName Props -NotePropertyValue $props
    $script:ServerState | Add-Member -NotePropertyName StartupSeconds -NotePropertyValue `
        ([Math]::Round(([DateTime]::UtcNow - $started).TotalSeconds,3))
    Write-Host "Started llama-server pid=$($proc.Id), slots=$Slots, url=$url, startup=$($script:ServerState.StartupSeconds)s"
    return $script:ServerState
}

function Stop-DeemServer {
    if ($null -eq $script:ServerState) { return }
    $proc = $script:ServerState.Process
    if (-not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        $null = $proc.WaitForExit(30000)
    }
    $script:ServerState = $null
}

function Invoke-Environment {
    try {
        $server = Start-DeemServer -Slots 1 -Purpose 'environment'
        Invoke-Python -Arguments @((Join-Path $V2 'capture_environment.py'), '--run-dir', $RunDir,
            '--base-url', $server.Url, '--server-log', $server.Stderr) | Out-Null
    } finally { Stop-DeemServer }
}

function Invoke-Dataset {
    $datasets = Join-Path $DbRoot 'benchmarks\datasets'
    Invoke-Python -Arguments @((Join-Path $V2 'audit_dataset.py'), '--run-dir', $RunDir,
        '--dataset', (Join-Path $datasets 'cases.jsonl'), '--dataset-name', 'original_623') | Out-Null
    Invoke-Python -Arguments @((Join-Path $V2 'audit_dataset.py'), '--run-dir', $RunDir,
        '--dataset', (Join-Path $datasets 'cases-v2.jsonl'), '--dataset-name', 'new_synthetic_source') | Out-Null
    Invoke-Python -AllowedExitCodes @(0,2) -Arguments @((Join-Path $V2 'repair_mojibake_v2.py'),
        '--run-dir', $RunDir, '--dataset', (Join-Path $datasets 'cases-v2.jsonl')) | Out-Null
    $repairCode = $script:LastPythonExitCode
    if ($repairCode -ne 0) { throw 'Synthetic dataset encoding repair has unresolved text; quality run is blocked.' }
    $repairedCases = Join-Path $RunDir 'inputs\cases-v2-utf8-repaired.jsonl'
    Invoke-Python -Arguments @((Join-Path $V2 'audit_dataset.py'), '--run-dir', $RunDir,
        '--dataset', $repairedCases, '--dataset-name', 'new_synthetic') | Out-Null
    Invoke-Python -Arguments @((Join-Path $V2 'audit_inputs.py'), '--run-dir', $RunDir) | Out-Null
    $legacy = Join-Path $DbRoot 'results\raw\quality-records.json'
    if (Test-Path -LiteralPath $legacy) {
        Invoke-Python -Arguments @((Join-Path $V2 'repro_v1_metric_bugs.py'), '--run-dir', $RunDir) | Out-Null
    } else { Write-Warning "Historical raw results missing; v1 reproduction NOT_RUN: $legacy" }
}

function Invoke-Quality {
    try {
        $server = Start-DeemServer -Slots 1 -Purpose 'quality'
        Invoke-Python -AllowedExitCodes @(0,2) -Arguments @((Join-Path $V2 'run_quality_v2.py'), 'deem-llamacpp-q4km',
            '--dataset', (Join-Path $DbRoot 'benchmarks\datasets\cases.jsonl'), '--dataset-name', 'original_623',
            '--warmup', '30', '--run-dir', $RunDir, '--base-url', $server.Url) | Out-Null
        $repairManifestPath = Join-Path $RunDir 'inputs\cases-v2-utf8-repair.json'
        if (-not (Test-Path -LiteralPath $repairManifestPath)) {
            throw 'Synthetic dataset repair manifest is missing; refusing its quality run.'
        }
        $repairManifest = Get-Content -LiteralPath $repairManifestPath -Raw | ConvertFrom-Json
        if ($repairManifest.status -ne 'PASS') {
            throw "Synthetic dataset repair status is $($repairManifest.status); refusing its quality run."
        }
        Invoke-Python -AllowedExitCodes @(0,2) -Arguments @((Join-Path $V2 'run_quality_v2.py'), 'deem-llamacpp-q4km',
            '--dataset', (Join-Path $RunDir 'inputs\cases-v2-utf8-repaired.jsonl'), '--dataset-name', 'new_synthetic',
            '--warmup', '30', '--run-dir', $RunDir, '--base-url', $server.Url) | Out-Null
    } finally { Stop-DeemServer }
}

function Invoke-Performance {
    foreach ($slots in @(1,2,4)) {
        try {
            $server = Start-DeemServer -Slots $slots -Purpose "performance"
            Invoke-Python -AllowedExitCodes @(0,2) -Arguments @((Join-Path $V2 'run_perf_v2.py'), '--run-dir', $RunDir,
                '--base-url', $server.Url, '--primary-samples', '250', '--secondary-samples', '200',
                '--conc-samples', '200') | Out-Null
        } catch {
            $performanceDir = Join-Path $RunDir 'performance'
            New-Item -ItemType Directory -Path $performanceDir -Force | Out-Null
            $failurePath = Join-Path $performanceDir "perf-slots$slots.json"
            if (-not (Test-Path -LiteralPath $failurePath)) {
                [ordered]@{ status='FAIL'; server_slots=$slots; error=$_.Exception.Message;
                    captured_at_utc=[DateTime]::UtcNow.ToString('o'); blocks=@() } |
                    ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $failurePath -Encoding utf8
            }
            $script:PhaseErrors += [ordered]@{ phase="performance-slots-$slots";
                error=$_.Exception.Message; timestamp_utc=[DateTime]::UtcNow.ToString('o') }
            Write-Warning "Performance slots=$slots failed; continuing to other slot counts: $($_.Exception.Message)"
        } finally { Stop-DeemServer }
    }
}

function Invoke-Stress {
    $lifeDir = Join-Path $RunDir 'stress'
    New-Item -ItemType Directory -Path $lifeDir -Force | Out-Null
    $lifecycle = [ordered]@{ started_at_utc=[DateTime]::UtcNow.ToString('o'); initial_startup_s=$null;
        reload_startup_s=$null; recovered_health=$false; first_pid=$null; reload_pid=$null; status='FAIL' }
    try {
        $server = Start-DeemServer -Slots 1 -Purpose 'stress'
        $lifecycle.initial_startup_s = $server.StartupSeconds
        $lifecycle.first_pid = $server.Process.Id
        Invoke-Python -AllowedExitCodes @(0,2) -Arguments @((Join-Path $V2 'run_stress_v2.py'), '--run-dir', $RunDir,
            '--base-url', $server.Url, '--sequential-count', '1000', '--determinism-cases', '100',
            '--random-count', '200', '--soak-seconds', '1800') | Out-Null
    } finally { Stop-DeemServer }
    try {
        $server = Start-DeemServer -Slots 1 -Purpose 'stress-reload'
        $lifecycle.reload_startup_s = $server.StartupSeconds
        $lifecycle.reload_pid = $server.Process.Id
        $health = Invoke-RestMethod -Uri "$($server.Url)/health" -TimeoutSec 10
        $props = Invoke-RestMethod -Uri "$($server.Url)/props" -TimeoutSec 20
        $lifecycle.recovered_health = ($null -ne $health -and $null -ne $props.default_generation_settings)
        $lifecycle.status = if ($lifecycle.recovered_health) { 'PASS' } else { 'FAIL' }
    } finally { Stop-DeemServer }
    $lifecycle.completed_at_utc = [DateTime]::UtcNow.ToString('o')
    $lifecycle | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $lifeDir 'lifecycle.json') -Encoding utf8
    if ($lifecycle.status -ne 'PASS') { throw 'Model reload health check failed' }
}

function Write-ParityBlocker {
    param([string]$Arm, [string]$Reason)
    $parityDir = Join-Path $RunDir 'parity'
    New-Item -ItemType Directory -Path $parityDir -Force | Out-Null
    $path = Join-Path $parityDir "arm-$Arm.json"
    if (-not (Test-Path -LiteralPath $path)) {
        [ordered]@{ arm=$Arm; status='BLOCKED'; partial=$true; n_cases=0; case_ids=@(); rows=@();
            minimum_required=200; minimum_sample_met=$false; blocked_reason=$Reason;
            captured_at_utc=[DateTime]::UtcNow.ToString('o') } |
            ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $path -Encoding utf8
    }
}

function Invoke-Parity {
    $parityScript = Join-Path $V2 'run_parity_v2.py'
    $syntheticDataset = Join-Path $RunDir 'inputs\cases-v2-utf8-repaired.jsonl'
    $repairManifestPath = Join-Path $RunDir 'inputs\cases-v2-utf8-repair.json'
    if (-not (Test-Path -LiteralPath $syntheticDataset) -or -not (Test-Path -LiteralPath $repairManifestPath)) {
        throw 'Repaired synthetic dataset or its audit manifest is missing; parity cannot run.'
    }
    $repairManifest = Get-Content -LiteralPath $repairManifestPath -Raw | ConvertFrom-Json
    if ($repairManifest.status -ne 'PASS') {
        throw "Synthetic dataset repair status is $($repairManifest.status); refusing parity."
    }
    try {
        Invoke-Python -AllowedExitCodes @(0,2) -Arguments @($parityScript, '--arm', 'bf16',
            '--limit', '200', '--warmup', '30', '--run-dir', $RunDir,
            '--synthetic-dataset', $syntheticDataset) | Out-Null
    } catch {
        Write-ParityBlocker -Arm 'bf16' -Reason $_.Exception.Message
        $script:PhaseErrors += [ordered]@{ phase='parity-bf16'; error=$_.Exception.Message;
            timestamp_utc=[DateTime]::UtcNow.ToString('o') }
        Write-Warning "BF16 parity blocked; continuing with Q4 arms: $($_.Exception.Message)"
    }

    foreach ($arm in @('q4cuda','q4cpu')) {
        $port = if ($arm -eq 'q4cuda') { 8321 } else { 8322 }
        $gpuLayers = if ($arm -eq 'q4cuda') { 99 } else { 0 }
        try {
            $server = Start-DeemServer -Slots 1 -Port $port -Purpose "parity-$arm" -GpuLayers $gpuLayers
            Invoke-Python -AllowedExitCodes @(0,2) -Arguments @($parityScript, '--arm', $arm,
                '--limit', '200', '--warmup', '30', '--run-dir', $RunDir,
                '--base-url', $server.Url, '--synthetic-dataset', $syntheticDataset) | Out-Null
        } catch {
            Write-ParityBlocker -Arm $arm -Reason $_.Exception.Message
            $script:PhaseErrors += [ordered]@{ phase="parity-$arm"; error=$_.Exception.Message;
                timestamp_utc=[DateTime]::UtcNow.ToString('o') }
            Write-Warning "Parity arm $arm blocked; continuing: $($_.Exception.Message)"
        } finally { Stop-DeemServer }
    }
    Invoke-Python -AllowedExitCodes @(0,2,3) -Arguments @((Join-Path $V2 'merge_parity.py'),
        '--run-dir', $RunDir) | Out-Null
}

function Invoke-Verify {
    Invoke-Python -AllowedExitCodes @(0,2,3) -Arguments @((Join-Path $V2 'compute_metrics.py'), '--run-dir', $RunDir) | Out-Null
    Invoke-Python -AllowedExitCodes @(0,2,3) -Arguments @((Join-Path $V2 'validate_results.py'), '--run-dir', $RunDir) | Out-Null
}

function Invoke-Report {
    Invoke-Python -AllowedExitCodes @(0,2,3) -Arguments @((Join-Path $V2 'build_report_v2.py'), '--run-dir', $RunDir) | Out-Null
}

$plan = if ($Phase -eq 'all') { @('environment','dataset','quality','performance','stress','parity','verify','report') } else { @($Phase) }
foreach ($name in $plan) {
    Write-Host "=== Phase: $name ==="
    try {
        switch ($name) {
            'environment' { Invoke-Environment }
            'dataset' { Invoke-Dataset }
            'quality' { Invoke-Quality }
            'performance' { Invoke-Performance }
            'stress' { Invoke-Stress }
            'parity' { Invoke-Parity }
            'verify' { Invoke-Verify }
            'report' { Invoke-Report }
        }
        Write-Host "=== Phase complete: $name ==="
    } catch {
        $detail = [ordered]@{ phase=$name; error=$_.Exception.Message; timestamp_utc=[DateTime]::UtcNow.ToString('o') }
        $script:PhaseErrors += $detail
        Write-Warning "Phase $name failed: $($_.Exception.Message)"
        Stop-DeemServer
        if ($Phase -ne 'all') { break }
    }
}
$pipelineStatus = if ($script:PhaseErrors.Count) { 'PARTIAL' } else { 'COMPLETE' }
$pipeline = [ordered]@{ run_id=$RunId; run_dir=$RunDir; requested_phase=$Phase;
    errors=$script:PhaseErrors; status=$pipelineStatus;
    completed_at_utc=[DateTime]::UtcNow.ToString('o') }
$pipelinePath = Join-Path $RunDir 'pipeline-status.json'
if (-not (Test-Path -LiteralPath $pipelinePath)) {
    $pipeline | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $pipelinePath -Encoding utf8
} else {
    Write-Warning "pipeline-status.json already exists; preserved prior record"
}
Write-Host "Run directory: $RunDir"
if ($script:PhaseErrors.Count) { exit 2 }
