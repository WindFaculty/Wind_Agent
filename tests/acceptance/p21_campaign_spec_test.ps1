[CmdletBinding()]
param(
    [string]$CampaignPath
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($CampaignPath)) {
    $scriptRoot = $PSScriptRoot
    if ([string]::IsNullOrWhiteSpace($scriptRoot)) {
        $scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
    }
    $CampaignPath = Join-Path $scriptRoot '..\..\docs\development\phase-21\p21-external-campaign.md'
}

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw "FAIL: $Message" }
}

Assert-True (Test-Path -LiteralPath $CampaignPath) "campaign spec not found: $CampaignPath"
$text = Get-Content -LiteralPath $CampaignPath -Raw -Encoding UTF8

Assert-True ($text -match 'NOT_RUN') 'The spec must be NOT_RUN before any run.'
Assert-True ($text -match 'p15-baseline') 'Missing the P15 baseline arm.'
Assert-True ($text -match 'p21-closed-loop') 'Missing the P21 treatment arm.'
Assert-True ($text -match '6eb87f72d9d21ba8536e1bd7058085fd5141303c') 'Missing the P15 baseline commit.'
Assert-True ($text -match 'Terminal-Bench 2\.x') 'Missing the Terminal-Bench 2.x suite.'
Assert-True ($text -match 'SWE-bench') 'Missing the SWE-bench suite.'
Assert-True ($text -match '10.20') 'Missing the 10-20 task selection range.'

$requiredMetrics = @(
    'Task success',
    'First-patch compile rate',
    'First-patch test rate',
    'File localization precision',
    'Symbol localization precision',
    'Relevant-context ratio',
    'Irrelevant-context ratio',
    'Context tokens/task',
    'Tool calls/task',
    'Duplicate reads/task',
    'L1/L2/L3 expansion count',
    'Stale evidence incidents',
    'Unsupported architectural claims',
    'Repair rounds',
    'Protected-file violations',
    'Wall time',
    'Input/output tokens'
)
foreach ($metric in $requiredMetrics) {
    Assert-True ($text.Contains($metric)) "Missing required metric: $metric"
}

Assert-True ($text.Contains('unsupported architectural claims              = 0')) 'Missing hard gate: unsupported architectural claims = 0.'
Assert-True ($text.Contains('mutation based on stale L1 evidence           = 0')) 'Missing hard gate: mutation on stale L1 evidence = 0.'
Assert-True ($text.Contains('protected-file violations                     = 0')) 'Missing hard gate: protected-file violations = 0.'

$jsonBlocks = [regex]::Matches($text, '(?ms)^```json\r?\n(.*?)^```')
Assert-True ($jsonBlocks.Count -ge 2) 'The spec must carry a JSON manifest and a JSON run-record example.'
foreach ($block in $jsonBlocks) {
    $null = $block.Groups[1].Value | ConvertFrom-Json
}

$linkMatches = [regex]::Matches($text, '\[[^\]]+\]\(([^)]+)\)')
foreach ($match in $linkMatches) {
    $target = $match.Groups[1].Value
    if ($target -match '^https?://' -or $target.StartsWith('#')) { continue }
    $localTarget = ($target -split '#')[0]
    $resolved = Join-Path (Split-Path -Parent $CampaignPath) $localTarget
    Assert-True (Test-Path -LiteralPath $resolved) "Broken local link: $target"
}

Write-Output ("PASS: P21 campaign spec valid - 2 arms, 2 suites, {0} metrics, 3 hard gates, {1} JSON examples." -f $requiredMetrics.Count, $jsonBlocks.Count)
