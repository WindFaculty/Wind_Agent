# P34 benchmark launcher.
# Resolves the pinned KiraAI credential from the local secret store, pins the
# benchmark configuration (P34.3.1) and starts a harbor job.
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File benchmark_runs\harness\run_bench.ps1 `
#       -JobName canary -JobsDir benchmark_runs\terminal_bench_2_1\rc_329cbd1 `
#       -Tasks terminal-bench/log-summary-date-ranges,... -Concurrent 2
param(
    [Parameter(Mandatory = $true)][string]$JobName,
    [Parameter(Mandatory = $true)][string]$JobsDir,
    [Parameter(Mandatory = $true)][string]$Tasks,
    [int]$Concurrent = 2,
    [int]$MaxRetries = 1,
    # G6.1: harbor resolves the agent deadline as
    #   min(task [agent] timeout_sec, --agent-max-timeout) * multiplier
    # (harbor/trial/trial.py `_resolve_timeout_sec`). The 10-task set is not
    # uniform: 750s (overfull-hbox), 900s (5 tasks), 1800s (3), 3600s
    # (circuit-fibsqrt). Only the smallest one binds, because the turn budget
    # the adapter asks for (1380000 ms) has to expire BEFORE harbor kills the
    # trial. At 750s harbor would win that race and the loop would never
    # finalize or report; at 1500s the turn budget wins.
    [double]$AgentTimeoutMultiplier = 2.0,
    # P37: expected requested-task count; the canary only proves capacity when
    # requested == scheduled == started == finished.
    [int]$ExpectedTasks = 0,
    # P37.1: benchmark provider override. Defaults reproduce the P34 pinned
    # KiraAI configuration; setting any of these makes this a separate run.
    #
    # `KIRAAI_API_KEY` is the name that has ever worked. The shorter
    # `KIRA_API_KEY` was the default until the credential move, and every run
    # after it had to pass `-CredentialEnv KIRAAI_API_KEY` by hand to get past
    # a 401 -- see docs/codex-adoption-plan.md around the `cred-check` rows.
    [string]$Model = 'deepseek-v4-flash-free',
    [string]$Provider = '',
    [string]$Endpoint = '',
    [string]$CredentialEnv = 'KIRAAI_API_KEY'
)

$taskList = @($Tasks -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSCommandPath))

# --- P37 preflight: harbor silently drops task names that do not match the
# --- dataset (P36: 10 requested / 9 scheduled because of a typo). Fail fast.
if ($taskList.Count -eq 0) {
    throw "no tasks requested; nothing to schedule"
}
if ($ExpectedTasks -gt 0 -and $taskList.Count -ne $ExpectedTasks) {
    throw "preflight: requested $($taskList.Count) tasks but -ExpectedTasks $ExpectedTasks"
}
# A non-positive multiplier is silently accepted by harbor and collapses every
# agent deadline to 0, so every trial dies instantly with a confusing timeout.
if ($AgentTimeoutMultiplier -le 0) {
    throw "preflight: -AgentTimeoutMultiplier must be > 0 (got $AgentTimeoutMultiplier)"
}
$duplicates = @($taskList | Group-Object | Where-Object { $_.Count -gt 1 } | ForEach-Object { $_.Name })
if ($duplicates.Count -gt 0) {
    throw "preflight: duplicate task names requested: $($duplicates -join ', ')"
}
$cacheRoot = Join-Path $env:USERPROFILE '.cache\harbor\tasks\packages\terminal-bench'
if (-not (Test-Path -LiteralPath $cacheRoot)) {
    throw "preflight: harbor task cache not found at $cacheRoot; run an oracle smoke first"
}
$available = @(Get-ChildItem -LiteralPath $cacheRoot -Directory | Select-Object -ExpandProperty Name)
$missing = @($taskList | Where-Object {
        $name = $_
        if ($name.StartsWith('terminal-bench/')) {
            $name = $name.Substring('terminal-bench/'.Length)
        }
        -not ($available -contains $name)
    })
if ($missing.Count -gt 0) {
    $suggestions = @($missing | ForEach-Object {
            $slug = if ($_.StartsWith('terminal-bench/')) { $_.Substring('terminal-bench/'.Length) } else { $_ }
            $normalized = $slug -replace '[^a-z0-9]', ''
            $closest = @($available | Where-Object { (($_ -replace '[^a-z0-9]', '')) -eq $normalized })
            if ($closest.Count -gt 0) { "$_ -> did you mean $($closest[0])?" } else { $_ }
        })
    throw "preflight: task name(s) not present in the dataset: $($missing -join ', '). $($suggestions -join '; ')"
}
Write-Host "[bench] preflight ok: $($taskList.Count)/$($taskList.Count) task names resolved"

# Last resort, and a known-bad one: the key *files* are the credentials that
# were rotated away. Measured 401 against both of them while
# `KIRAAI_API_KEY` in the environment answered 200 on the same request, so a
# run that silently falls through to here will fail at the provider rather
# than at the preflight. Kept because the file is still the right shape for
# anyone whose copy is current -- but if the run dies on auth, look here first.
$keyCandidates = @(
    (Join-Path $env:TEMP 'opencode\kira.key'),
    (Join-Path $env:USERPROFILE '.windagent\model_gateway.key')
)
if (-not [Environment]::GetEnvironmentVariable($CredentialEnv)) {
    $keyFile = $keyCandidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $keyFile) {
        throw "credential $CredentialEnv is not set and no key file found; checked: $($keyCandidates -join ', ')"
    }
    Set-Item -Path "env:$CredentialEnv" -Value (Get-Content -LiteralPath $keyFile -Raw).Trim()
    Write-Host "[bench] credential $CredentialEnv loaded from $keyFile"
    # Deliberately loud. This line falling through to a file is what identified
    # a revoked credential in the first place -- keep it louder than a plain
    # status line, because a 401 several minutes into a run is the expensive
    # way to learn it.
    Write-Warning "[bench] $CredentialEnv was not in the environment and came from a key FILE. Files have measured 401; the environment variable has measured 200. If this run fails on auth, export $CredentialEnv instead."
}
else {
    Write-Host "[bench] credential $CredentialEnv already set in the environment"
}
if ($Provider) { $env:WIND_HARBOR_PROVIDER = $Provider }
if ($Endpoint) { $env:WIND_HARBOR_ENDPOINT = $Endpoint }
$env:WIND_HARBOR_CREDENTIAL_ENV = $CredentialEnv
$env:PYTHONPATH = Join-Path $repo 'benchmark_runs\harness'
# Rich renders a spinner whose Braille glyphs cannot be encoded on a cp1252
# console: harbor crashed with UnicodeEncodeError in wind-smoke-6. Force UTF-8
# for the harbor Python process (stdout/stderr are redirected to files).
$env:PYTHONIOENCODING = 'utf-8'
$env:PYTHONUTF8 = '1'
$JobsDir = Join-Path $repo $JobsDir
# Start-Process does NOT raise when -RedirectStandardOutput names a file in a
# directory that does not exist: it returns a process object whose ExitCode is
# null, writes no log, creates no job dir, and the run "completes" with exit 0
# having measured nothing. Verified 2026-09-30 -- the 2-task credential canary
# reported `harbor exit=` (empty) and left no output behind. Every historical
# job happened to pass a JobsDir that already existed, so the gap was invisible.
New-Item -ItemType Directory -Force -Path $JobsDir | Out-Null

$harborArgs = @(
    'run',
    '--dataset', 'terminal-bench/terminal-bench-2-1',
    '--agent', 'wind_harbor.wind_agent:WindAgent',
    '--model', $Model,
    '--jobs-dir', $JobsDir,
    '--job-name', $JobName,
    '--n-concurrent', $Concurrent,
    '--max-retries', $MaxRetries,
    # G6.1: scale only the AGENT phase. The verifier keeps the task's own
    # budget, so raising the agent deadline cannot silently relax the reward.
    # Formatted invariantly: a fractional multiplier on a comma-decimal locale
    # would otherwise reach typer as "2,5" and fail to parse.
    '--agent-timeout-multiplier', $AgentTimeoutMultiplier.ToString([System.Globalization.CultureInfo]::InvariantCulture),
    '--retry-include', 'ApiRateLimitError',
    '--retry-include', 'ApiOverloadedError',
    '--retry-include', 'ApiInternalServerError',
    '--retry-include', 'ApiConnectionClosedError',
    '--retry-include', 'ApiResponseStalledError',
    '--retry-include', 'UnknownApiError',
    '--yes'
)
foreach ($task in $taskList) {
    $harborArgs += @('--include-task-name', $task)
}

$outLog = Join-Path $JobsDir "$JobName.out.log"
$errLog = Join-Path $JobsDir "$JobName.err.log"
# The verdict goes on disk next to the job, not only into a status code. This
# harness already ships two silent-success paths (the missing-JobsDir no-op and
# the unmaterialized ExitCode, both noted below), and a third showed up on
# 2026-09-30: the 12-task campaign printed "canary schedule verification
# FAILED" -- run_bench.ps1's own `exit 3` path -- while the caller reported
# "[exited with code 0]". The script was vindicated there: re-running the same
# block by hand exits 3, so the swallowed code was the caller's doing. But
# "the caller must plumb the status code correctly" is exactly the assumption
# that has now failed once, so the outcome is recorded where no caller can lose
# it. UTF-8 without a BOM on purpose: Set-Content -Encoding utf8 on Windows
# PowerShell 5.1 writes a BOM, and a leading BOM breaks strict JSON parsers.
function Write-RunStatus {
    param([bool]$ScheduleVerified, $ScheduleExit, $FinalExit)
    $payload = [ordered]@{
        job            = $JobName
        model          = $Model
        credential_env = $CredentialEnv
        tasks          = $taskList.Count
        harbor_exit    = $harborExit
        schedule_verified = $ScheduleVerified
        schedule_exit  = $ScheduleExit
        final_exit     = $FinalExit
        recorded_at    = (Get-Date -Format o)
    }
    $path = Join-Path $JobsDir "$JobName.status.json"
    $json = $payload | ConvertTo-Json
    [System.IO.File]::WriteAllText($path, $json, [System.Text.UTF8Encoding]::new($false))
    Write-Host "[bench] status -> $path"
}
Write-Host "[bench] job=$JobName tasks=$($taskList.Count) concurrent=$Concurrent retries=$MaxRetries"

Write-Host "[bench] agent_timeout_multiplier=$AgentTimeoutMultiplier"
Write-Host "[bench] provider=$(if ($Provider) { $Provider } else { 'kira (pinned)' }) model=$Model credential_env=$CredentialEnv"
Write-Host "[bench] logs: $outLog / $errLog"

# Start-Process keeps native stderr out of PowerShell's error-record handling:
# a harbor traceback must land verbatim in the .err.log instead of aborting the
# pipeline with a truncated NativeCommandError (learned in wind-smoke-6).
$harborExe = (Get-Command harbor).Source
$process = Start-Process -FilePath $harborExe -ArgumentList $harborArgs `
    -WorkingDirectory $repo -PassThru -WindowStyle Hidden `
    -RedirectStandardOutput $outLog -RedirectStandardError $errLog
# Touch .Handle before waiting. Without it the process object's ExitCode stays
# $null after WaitForExit() on this host, so line 164's `exit $process.ExitCode`
# was always 0: the launcher reported success for a run that never started
# (Docker down, 2026-09-30) and for a run that did. Observed `harbor exit=`
# empty on both a failing and a passing canary. Caching the handle forces the
# exit code to be materialized.
$null = $process.Handle
$process.WaitForExit()
$harborExit = $process.ExitCode
Write-Host "[bench] harbor exit=$harborExit"

# --- P37 post-run verification: requested == scheduled == started == finished.
$jobDir = Join-Path $JobsDir $JobName
$verifier = Join-Path $repo 'benchmark_runs\harness\verify_canary.py'
$python = (Get-Command python -ErrorAction SilentlyContinue).Source
if ($python -and (Test-Path -LiteralPath $verifier) -and (Test-Path -LiteralPath $jobDir)) {
    & $python $verifier $jobDir
    $scheduleExit = $LASTEXITCODE
    if ($scheduleExit -ne 0) {
        Write-Host "[bench] canary schedule verification FAILED (requested/scheduled/started/finished mismatch)"
        Write-RunStatus -ScheduleVerified $false -ScheduleExit $scheduleExit -FinalExit 3
        exit 3
    }
    Write-Host "[bench] canary schedule verification PASS"
    Write-RunStatus -ScheduleVerified $true -ScheduleExit 0 -FinalExit $harborExit
}
else {
    Write-Host "[bench] WARNING: python or verifier unavailable; schedule not verified"
    Write-RunStatus -ScheduleVerified $false -ScheduleExit $null -FinalExit $(if ($null -eq $harborExit) { 1 } else { $harborExit })
}
# $harborExit, not $process.ExitCode -- see the .Handle note above. A $null here
# still has to fail loudly: "ran nothing" is not a successful benchmark.
if ($null -eq $harborExit) { exit 1 }
exit $harborExit
