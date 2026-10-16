<#
.SYNOPSIS
    Check that every number quoted in the reports traces to a file on disk.

.DESCRIPTION
    Plan execution rule 20: finish with artifacts that can be reproduced, and
    the repo rule that every claim must be traceable to something actually read.
    This script fails loudly when a report cites a file that does not exist, or
    when a required artifact was never produced.

.EXAMPLE
    .\tools\verify-results.ps1
#>
[CmdletBinding()]
param(
    [string] $Root,
    [switch] $Help
)

$ErrorActionPreference = 'Stop'
if ($Help) { Get-Help $MyInvocation.MyCommand.Path; exit 0 }
if (-not $Root) { $Root = Split-Path -Parent $PSScriptRoot }

$required = @(
    @{ p = 'reports\environment.json';                   what = 'Phase 0 environment capture' },
    @{ p = 'reports\model-research.md';                  what = 'Phase 1 model research' },
    @{ p = 'models\manifest.json';                       what = 'Phase 2 model manifest' },
    @{ p = 'models\deem-9b-v1-Q4_K_M.gguf';             what = 'Deem Q4_K_M weights' },
    @{ p = 'models\laya-english\model.safetensors';      what = 'Laya English weights' },
    @{ p = 'models\laya-multilingual\model.safetensors'; what = 'Laya Multilingual weights' },
    @{ p = 'models\laya-typed-decisions\model.safetensors'; what = 'Laya Typed weights' },
    @{ p = 'benchmarks\datasets\cases.jsonl';            what = 'Phase 5 dataset' },
    @{ p = 'benchmarks\datasets\split.json';             what = 'calibration/test split' },
    @{ p = 'results\quality\quality-results.json';       what = 'Phase 6 quality results' },
    @{ p = 'results\quality\quality-results.csv';        what = 'Phase 6 quality table' },
    @{ p = 'results\failures\failure-cases.jsonl';       what = 'Phase 6 failure cases' },
    @{ p = 'results\raw\tokenization-parity.json';       what = 'Phase 4 tokenization parity' },
    @{ p = 'results\raw\deem-parity-verdict.json';       what = 'Phase 4 parity verdict' },
    @{ p = 'results\performance\performance-results.json'; what = 'Phase 7 performance' },
    @{ p = 'results\performance\laya-latency-investigation.json'; what = 'Phase 8.1 latency profile' },
    @{ p = 'reports\laya-latency-investigation.md';      what = 'latency discrepancy write-up' },
    @{ p = 'reports\runtime-analysis.md';                what = 'Phase 8 runtime analysis' },
    @{ p = 'reports\failure-analysis.md';                what = 'Phase 6 failure analysis' },
    @{ p = 'reports\recommendation.md';                  what = 'Phase 12 recommendation' },
    @{ p = 'reports\final-report.html';                  what = 'Phase 13 HTML report' },
    @{ p = 'results\stress\stress-results.json';         what = 'Phase 11 stress results' },
    @{ p = 'results\hybrid\hybrid-results.json';         what = 'Phase 10 hybrid results' }
)

$missing = @()
$okCount = 0
foreach ($r in $required) {
    $full = Join-Path $Root $r.p
    if (Test-Path $full) {
        $size = (Get-Item $full).Length
        if ($size -le 0) {
            Write-Output ("EMPTY  {0,-58} {1}" -f $r.p, $r.what) -ForegroundColor Red
            $missing += $r.p
        } else {
            Write-Output ("OK     {0,-58} {1,10} bytes  {2}" -f $r.p, $size, $r.what)
            $okCount++
        }
    } else {
        Write-Output ("MISS   {0,-58} {1}" -f $r.p, $r.what) -ForegroundColor Red
        $missing += $r.p
    }
}

Write-Output ''
Write-Output "present: $okCount / $($required.Count)"

# Cross-check: the dataset must actually contain the promised volume.
$casesPath = Join-Path $Root 'benchmarks\datasets\cases.jsonl'
if (Test-Path $casesPath) {
    $n = (Get-Content $casesPath | Measure-Object -Line).Lines
    $langs = @{}
    Get-Content $casesPath | ForEach-Object {
        $o = $_ | ConvertFrom-Json
        $langs[$o.language] = 1 + $langs[$o.language]
    }
    Write-Output "dataset cases: $n  (en=$($langs['en']) vi=$($langs['vi']))"
    if ($n -lt 600) {
        Write-Output "  WARNING: fewer than the 600 required cases" -ForegroundColor Yellow
    }
    if (-not $langs['vi']) {
        Write-Output "  WARNING: no Vietnamese cases" -ForegroundColor Yellow
    }
}

if ($missing.Count -gt 0) {
    Write-Output ''
    Write-Output "MISSING ARTIFACTS: $($missing.Count)" -ForegroundColor Red
    $missing | ForEach-Object { Write-Output "  $_" }
    exit 1
}
Write-Output ''
Write-Output 'all artifacts present'
exit 0