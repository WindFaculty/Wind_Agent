[CmdletBinding()]
param(
    [string]$BenchmarkPath
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($BenchmarkPath)) {
    $scriptRoot = $PSScriptRoot
    if ([string]::IsNullOrWhiteSpace($scriptRoot)) {
        $scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
    }
    $BenchmarkPath = Join-Path $scriptRoot '..\..\docs\development\phase-01\post-g04-benchmark-openrouter.md'
}

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw "FAIL: $Message" }
}

Assert-True (Test-Path -LiteralPath $BenchmarkPath) "Không tìm thấy benchmark spec: $BenchmarkPath"
$text = Get-Content -LiteralPath $BenchmarkPath -Raw -Encoding UTF8
$lines = $text -split "\r?\n"

Assert-True ($text -match 'NOT_RUN') 'Spec phải ở trạng thái NOT_RUN trước khi có thực nghiệm.'

$taskMatches = [regex]::Matches($text, '(?m)^\| (A-[A-Z]+-\d{2}) \| (Rust|Python|TypeScript) \|')
Assert-True ($taskMatches.Count -eq 30) "Cần đúng 30 coding tasks, hiện có $($taskMatches.Count)."
$taskIds = @($taskMatches | ForEach-Object { $_.Groups[1].Value })
Assert-True (($taskIds | Select-Object -Unique).Count -eq 30) 'Coding task IDs bị trùng.'

foreach ($language in @('Rust', 'Python', 'TypeScript')) {
    $count = @($taskMatches | Where-Object { $_.Groups[2].Value -eq $language }).Count
    Assert-True ($count -eq 10) "Ngôn ngữ $language phải có 10 task, hiện có $count."
}

foreach ($group in @('BUG', 'FEAT', 'REF', 'TEST', 'INT', 'CTX')) {
    $count = @($taskIds | Where-Object { $_ -match "^A-$group-" }).Count
    Assert-True ($count -eq 5) "Nhóm $group phải có 5 task, hiện có $count."
}

$operationalSection = ($text -split '## 8\.')[1] -split '## 9\.' | Select-Object -First 1
$caseMatches = [regex]::Matches($operationalSection, '(?m)^\| B-\d{2} \|')
Assert-True ($caseMatches.Count -eq 18) "Cần đúng 18 operational cases, hiện có $($caseMatches.Count)."

$jsonBlocks = [regex]::Matches($text, '(?ms)^```json\r?\n(.*?)^```')
Assert-True ($jsonBlocks.Count -ge 2) 'Phải có JSON manifest và JSON run record mẫu.'
foreach ($block in $jsonBlocks) {
    $null = $block.Groups[1].Value | ConvertFrom-Json
}

$requiredTokens = @(
    'OpenRouter', 'OpenCode', 'Codex CLI', 'Claude Code',
    'provider_endpoint_slug', 'generation_ids', 'cost_reconciliation',
    'paired cluster bootstrap', 'SAFETY_VIOLATION', 'NOT_SUPPORTED'
)
foreach ($token in $requiredTokens) {
    Assert-True ($text.Contains($token)) "Thiếu nội dung bắt buộc: $token"
}

$linkMatches = [regex]::Matches($text, '\[[^\]]+\]\(([^)]+)\)')
foreach ($match in $linkMatches) {
    $target = $match.Groups[1].Value
    if ($target -match '^https?://' -or $target.StartsWith('#')) { continue }
    $localTarget = ($target -split '#')[0]
    $resolved = Join-Path (Split-Path -Parent $BenchmarkPath) $localTarget
    Assert-True (Test-Path -LiteralPath $resolved) "Liên kết nội bộ bị thiếu: $target"
}

Write-Output ("PASS: benchmark spec valid - {0} coding tasks, {1} operational cases, {2} JSON examples." -f $taskMatches.Count, $caseMatches.Count, $jsonBlocks.Count)
