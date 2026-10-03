# P41 - re-measure Terminal-Bench 2.1 on mimo-v2.6-flash after the G2.4 fix.
#
# Run:  powershell -File run_p41_g2.ps1            (both routes, ~2h)
#       powershell -File run_p41_g2.ps1 -Smoke     (one task, proves the pipeline)
#
# Two runs, same model, same 12 tasks, only the route differs:
#   1. in_process - directly comparable to baseline p40-mimo12 (0.083, 8 stalled)
#   2. router     - measures the G2 fix inside wind-router (WIND_HARBOR_ROUTER=1)
#
# Needs a live KiraAI key in $env:KIRA_API_KEY, or in $env:TEMP\opencode\kira.key
# (the live key measures 37 chars). Every trial fails fast on a dead key, so a
# missing key wastes the whole hour rather than surfacing at minute one.

# PowerShell only binds named parameters from a param block, and it must be the
# first statement. Without this, `-Smoke` was silently ignored and the "smoke"
# run quietly executed all 12 tasks on both routes.
param([switch]$Smoke)

$ErrorActionPreference = 'Stop'

# Same resolution as run_bench.ps1:38 — the repo root is three levels up.
$repo = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSCommandPath))

# The 12 tasks of the baseline p40-mimo12/config.json, in their original order,
# each validated against the harbor cache (89 tasks under
# ~/.cache/harbor/tasks/packages/terminal-bench).
#
# The terminal-bench/ prefix is REQUIRED. run_bench.ps1's preflight strips it
# before checking the local cache, so preflight passes either way, but harbor
# filters against the fully qualified ids and dies with
# "No tasks matched the filter(s) ['regex-log']" on a bare name. The baseline
# config.json stores them prefixed; the first three P41 attempts did not.
$TaskNames = @(
    'write-compressor', 'torch-tensor-parallelism', 'dna-assembly',
    'torch-pipeline-parallelism', 'regex-chess', 'model-extraction-relu-logits',
    'path-tracing', 'regex-log', 'caffe-cifar-10',
    'llm-inference-batching-scheduler', 'circuit-fibsqrt',
    'merge-diff-arc-agi-task'
)
$Tasks = @($TaskNames | ForEach-Object { "terminal-bench/$_" })

$harness = Join-Path $PSScriptRoot 'run_bench.ps1'
if (-not (Test-Path $harness)) { throw "harness not found: $harness" }

# -Provider is deliberately NOT passed. The baseline dispatched 145 times under
# provider_id "kira" (the id the static catalog registers), and KiraAI is the
# vendor behind the endpoint kiraai.vn, not the id. Overriding it to "kiraai"
# would change the cost authorization tuple and break the A/B.

$keyFile = Join-Path $env:TEMP 'opencode\kira.key'
if (-not $env:KIRA_API_KEY -and -not (Test-Path $keyFile)) {
    $alt = Join-Path $env:USERPROFILE '.windagent\model_gateway.key'
    if (Test-Path $alt) {
        Write-Warning "no $keyFile - will fall back to $alt (the expired key)"
    }
}

$jobs = @(
    @{ Name = 'p41-mimo12-inprocess'; Router = 0 },
    @{ Name = 'p41-mimo12-router'; Router = 1 }
)

if ($Smoke) {
    $jobs = @(@{ Name = 'p41-smoke-inprocess'; Router = 0 })
    $Tasks = @('terminal-bench/regex-log')
}

foreach ($j in $jobs) {
    # run_bench.ps1:104 does `Join-Path $repo $JobsDir`, so an absolute path here
    # doubles into "D:\...\WindAgent\D:\...\WindAgent\..." — a segment NTFS cannot
    # create, which made Start-Process fail its stdout redirect and left
    # `harbor exit=` empty. Pass it repo-relative, as the baseline did.
    $jobsDir = "benchmark_runs\harness\jobs\$($j.Name)"
    $absJobsDir = Join-Path $repo $jobsDir
    if (Test-Path $absJobsDir) { Remove-Item -Recurse -Force $absJobsDir }
    New-Item -ItemType Directory -Force $absJobsDir | Out-Null

    if ($j.Router -eq 1) { $env:WIND_HARBOR_ROUTER = '1' }
    else { Remove-Item Env:\WIND_HARBOR_ROUTER -ErrorAction SilentlyContinue }

    Write-Host "=== $($j.Name): route=$($j.Router) ===" -ForegroundColor Cyan
    # run_bench.ps1 splits -Tasks on commas, so it wants one string, not an array.
    & $harness `
        -JobName $j.Name `
        -JobsDir $jobsDir `
        -Tasks ($Tasks -join ',') `
        -ExpectedTasks $Tasks.Count `
        -Model 'mimo-v2.6-flash' `
        -CredentialEnv 'KIRA_API_KEY'

    # Do not trust an exit code: Start-Process -PassThru leaves ExitCode NULL
    # (no cached handle), so run_bench.ps1 always prints an empty `harbor exit=`
    # even on success. Judge by stderr instead, and surface it either way.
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
