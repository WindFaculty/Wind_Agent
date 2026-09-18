# Worker 1 - F21 (Research) & F22 (Memory) evidence runner.
# Read-only against production logic: runs cargo tests and captures logs.
# Usage: pwsh -File artifacts/feature-validation/run_20260918_v1/repro/w1_f21_f22_test.ps1
$ErrorActionPreference = 'Continue'

$root   = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..')).Path
$runDir = Join-Path $root 'artifacts\feature-validation\run_20260918_v1'
$evDir  = Join-Path $runDir 'evidence'
$cmdLog = Join-Path $runDir 'commands.jsonl'

New-Item -ItemType Directory -Force -Path $evDir | Out-Null

# case_id -> ordered list of cargo commands (prescribed + adjacent supporting)
$cases = [ordered]@{
  'f21_01' = @(
    'cargo test -p wind-integration-research --lib -- calculation',
    'cargo test -p wind-integration-research --lib -- normalize'
  )
  'f21_02' = @(
    'cargo test -p wind-integration-research --lib -- claim',
    'cargo test -p wind-integration-research --lib -- fabricated'
  )
  'f21_03' = @(
    'cargo test -p wind-integration-research --lib -- source',
    'cargo test -p wind-integration-research --lib -- fixture'
  )
  'f21_04' = @(
    'cargo test -p wind-runtime --test engine_recovery -- wa07_t04'
  )
  'f21_05' = @(
    'cargo test -p wind-integration-research --lib -- adapter',
    'cargo test -p wind-runtime --test engine_recovery -- wa07_t06'
  )
  'f21_06' = @(
    'cargo test -p wind-integration-research --lib'
  )
  'f22_01' = @(
    'cargo test -p wind-memory --lib -- collection',
    'cargo test -p wind-runtime --test memory_skills_gates -- wa08_t06'
  )
  'f22_02' = @(
    'cargo test -p wind-runtime --test memory_skills_gates -- wa08_t01',
    'cargo test -p wind-runtime --test memory_skills_gates -- wa08_t03',
    'cargo test -p wind-memory --lib -- scope_matching_isolates_projects'
  )
  'f22_03' = @(
    'cargo test -p wind-memory --lib -- invalidation'
  )
  'f22_04' = @(
    'cargo test -p wind-memory --lib -- lessons'
  )
  'f22_05' = @(
    'cargo test -p wind-runtime --test memory_skills_gates -- wa08_t02',
    'cargo test -p wind-memory --lib -- one_success_run_is_only_a_hypothesis'
  )
  'f22_06' = @(
    'cargo test -p wind-memory --lib'
  )
  'f22_07' = @(
    'cargo test -p wind-memory --lib -- retrieval',
    'cargo test -p wind-memory --lib -- collection_is_idempotent_and_never_double_counts_cost'
  )
}

$results = [ordered]@{}
foreach ($case in $cases.Keys) {
  $log = Join-Path $evDir ($case + '.log')
  if (Test-Path $log) { Remove-Item -LiteralPath $log -Force }
  $attempts = @()
  foreach ($cmd in $cases[$case]) {
    $stamp = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    "===== $stamp`n$ $cmd`n" | Out-File -FilePath $log -Append -Encoding utf8
    $output = & cmd /c "$cmd 2>&1"
    $code = $LASTEXITCODE
    $output | Out-File -FilePath $log -Append -Encoding utf8
    "----- exit_code=$code`n" | Out-File -FilePath $log -Append -Encoding utf8
    $attempts += ,@{ command = $cmd; exit_code = $code }
    $entry = [ordered]@{ command = $cmd; exit_code = $code; timestamp = $stamp; feature = $case.Substring(0,3).ToUpper(); worker = 'w1'; case_id = $case.Substring(0,3).ToUpper() + '-' + $case.Substring(4) }
    ($entry | ConvertTo-Json -Compress) | Out-File -FilePath $cmdLog -Append -Encoding utf8
    Write-Output ("{0} -> exit {1} : {2}" -f $case, $code, $cmd)
  }
  $results[$case] = $attempts
}

Write-Output '--- summary ---'
($results | ConvertTo-Json -Depth 5) | Write-Output
