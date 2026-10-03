# P42 - re-run Terminal-Bench 2.1 on a free OpenRouter model, to separate
# "Wind is broken" from "mimo is the problem".
#
# Run:  powershell -File run_p42_free_model.ps1            (both routes, ~2h)
#       powershell -File run_p42_free_model.ps1 -Smoke     (one task, ~15min)
#
# P41 established that the mimo trial is not a transport fault: 4 of 6 calls
# completed in 2-5 s and only 2 stalled with no first_token_at at all. Whether
# mimo is simply worse at these tasks, or Wind mishandles its stream, is not
# answerable from a single model. Running a second model is the test.
#
# north-mini-code:free is chosen over laguna-s-2.1:free because the latter
# returned HTTP 429 "temporarily rate-limited upstream" on 4 of 6 probe calls,
# which would measure OpenRouter's free-tier queue rather than the model.
#
# Both models are already in the static catalog (static_catalog.rs:430 and
# :379), so this needs no rebuild: the musl binary pins the catalog at compile
# time and a catalog edit would not reach it. That is also why
# inclusionai/ling-3.0-flash-fin is not an option - the catalog carries
# ling-3.0-flash-vl:free (:394), a different id, and the capability gate
# rejects unknown models before any network dispatch.
#
# Needs a live OPENROUTER_API_KEY. That key currently reports "Key limit
# exceeded (total limit)" for paid models; :free models are unaffected as far as
# the probes show, which is what the smoke run verifies before the 12-task run
# spends two hours on it.

param([switch]$Smoke)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSCommandPath))
$harness = Join-Path $PSScriptRoot 'run_bench.ps1'
if (-not (Test-Path $harness)) { throw "harness not found: $harness" }

$TaskNames = @(
    'write-compressor', 'torch-tensor-parallelism', 'dna-assembly',
    'torch-pipeline-parallelism', 'regex-chess', 'model-extraction-relu-logits',
    'path-tracing', 'regex-log', 'caffe-cifar-10',
    'llm-inference-batching-scheduler', 'circuit-fibsqrt',
    'merge-diff-arc-agi-task'
)
$Tasks = @($TaskNames | ForEach-Object { "terminal-bench/$_" })

$Model = 'north-mini-code:free'

# The endpoint is a separate axis from the provider id, and getting this wrong
# fails in a way that looks like an auth bug. wind_agent.py:129 hardcodes
# PROVIDER_ENDPOINT = "https://kiraai.vn/api/v1", and :201 only reads
# WIND_HARBOR_ENDPOINT as an override. Passing -Provider openrouter alone
# therefore sent the OpenRouter key to KiraAI, which rejected it as
# "Invalid or expired session token" - KiraAI reads a credential that is not
# kira_-prefixed as a session token, not an API key. run_bench.ps1 has no
# -Endpoint parameter, so the env var is the only route.
$env:WIND_HARBOR_ENDPOINT = 'https://openrouter.ai/api/v1'

$jobs = @(
    @{ Name = 'p42-free-inprocess'; Router = 0 },
    @{ Name = 'p42-free-router'; Router = 1 }
)

if ($Smoke) {
    $jobs = @(@{ Name = 'p42-free-smoke3'; Router = 0 })
    $Tasks = @('terminal-bench/regex-log')
}

foreach ($j in $jobs) {
    # Refuse rather than delete. A recursive delete of a jobs dir is how a
    # finished run's evidence gets destroyed by a mistyped -JobName, and the
    # P41 trial data is still the only record of the mimo failure. Pick a new
    # name or move the old dir aside instead.
    $jobsDir = "benchmark_runs\harness\jobs\$($j.Name)"
    $absJobsDir = Join-Path $repo $jobsDir
    if (Test-Path $absJobsDir) {
        throw "jobs dir already exists: $absJobsDir - move it aside or pass a different job name"
    }
    New-Item -ItemType Directory -Force $absJobsDir | Out-Null

    if ($j.Router -eq 1) { $env:WIND_HARBOR_ROUTER = '1' }
    else { Remove-Item Env:\WIND_HARBOR_ROUTER -ErrorAction SilentlyContinue }

    Write-Host "=== $($j.Name): route=$($j.Router) model=$Model ===" -ForegroundColor Cyan
    # run_bench.ps1 splits -Tasks on commas, so it wants one string.
    # -Provider openrouter is required here: the catalog ids are all
    # "openrouter/..." and the default pinned provider is kira.
    & $harness `
        -JobName $j.Name `
        -JobsDir $jobsDir `
        -Tasks ($Tasks -join ',') `
        -ExpectedTasks $Tasks.Count `
        -Provider 'openrouter' `
        -Model $Model `
        -CredentialEnv 'OPENROUTER_API_KEY'

    # Start-Process -PassThru leaves ExitCode NULL (no cached handle), so
    # run_bench.ps1 always prints an empty `harbor exit=` even on success.
    # Judge by stderr instead.
    $outLog = Join-Path $absJobsDir "$($j.Name).out.log"
    $errLog = Join-Path $absJobsDir "$($j.Name).err.log"
    $outBytes = if (Test-Path $outLog) { (Get-Item $outLog).Length } else { 0 }
    $errText = if (Test-Path $errLog) { Get-Content $errLog -Raw } else { '' }
    $traceback = $errText -match 'Traceback|ValueError|Error:'
    if ($traceback) {
        Write-Error "$($j.Name) failed inside harbor. Last 12 lines of stderr:"
        Write-Error (($errText -split "`n" | Select-Object -Last 12) -join "`n")
        break
    }
    Write-Host "=== $($j.Name) produced $outBytes stdout bytes, no traceback ===" -ForegroundColor Yellow
}
