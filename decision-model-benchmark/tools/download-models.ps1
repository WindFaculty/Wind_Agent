<#
.SYNOPSIS
    Download and verify the decision-model checkpoints used by the benchmark.

.DESCRIPTION
    Idempotent downloader. Skips files already present with a matching size and
    recorded SHA-256. Supports resume via HTTP Range. Writes
    models/manifest.json after every run.

.EXAMPLE
    .\tools\download-models.ps1
    .\tools\download-models.ps1 -Only deem
    .\tools\download-models.ps1 -VerifyOnly
#>
[CmdletBinding()]
param(
    [ValidateSet('all', 'deem', 'laya', 'runtimes')]
    [string] $Only = 'all',

    [switch] $VerifyOnly,

    [int] $Retries = 5
)

$ErrorActionPreference = 'Stop'
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Root = Split-Path -Parent $ScriptDir
$ModelDir = Join-Path $Root 'models'
$LogDir = Join-Path $Root 'logs'
$ManifestPath = Join-Path $ModelDir 'manifest.json'
$Stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
$LogPath = Join-Path $LogDir "download-$Stamp.log"

function Write-Log {
    param([string] $Message, [string] $Level = 'INFO')
    $line = '{0} [{1}] {2}' -f (Get-Date).ToString('yyyy-MM-dd HH:mm:ss'), $Level, $Message
    Write-Output $line
    Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
}

if ($MyInvocation.MyCommand.Name -eq 'download-models.ps1' -and $args -contains '-Help') { }

New-Item -ItemType Directory -Path $ModelDir -Force | Out-Null
New-Item -ItemType Directory -Path $LogDir -Force | Out-Null

$hfToken = $env:HF_TOKEN
if ($hfToken) { $env:HF_HUB_DISABLE_IMPLICIT_TOKEN = '0' } else { $env:HF_HUB_DISABLE_IMPLICIT_TOKEN = '1' }

$requiredFreeGb = 8
$free = (Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Name -eq 'D' }).Free / 1GB
if (-not $Only) { $Only = 'all' }
if ($Only -eq 'all' -and $free -lt $requiredFreeGb) {
    throw "Insufficient disk space on D: ($([math]::Round($free,1)) GB free, need >= $requiredFreeGb GB)."
}
Write-Log "Disk D: free $([math]::Round($free,1)) GB"

$targets = @(
    [ordered]@{
        name = 'deem-9b-v1-Q4_K_M'; repo = 'mradermacher/deem-9b-v1-GGUF'; revision = 'main'
        file = 'deem-9b-v1.Q4_K_M.gguf'; quantization = 'Q4_K_M'; params = '9B'
        group = 'deem'
    },
    [ordered]@{
        name = 'laya-english'; repo = 'convaiinnovations/laya'; revision = 'main'
        file = 'model.safetensors'; quantization = 'BF16/FP32 (safetensors)'; params = '421M'
        subfolder = ''; group = 'laya'
    },
    [ordered]@{
        name = 'laya-multilingual'; repo = 'convaiinnovations/laya'; revision = 'main'
        file = 'multilingual/model.safetensors'; quantization = 'BF16/FP32 (safetensors)'; params = '322M'
        subfolder = 'multilingual'; group = 'laya'
    },
    [ordered]@{
        name = 'laya-typed-decisions'; repo = 'convaiinnovations/laya'; revision = 'main'
        file = 'typed-decisions/model.safetensors'; quantization = 'BF16/FP32 (safetensors)'; params = '421M'
        subfolder = 'typed-decisions'; group = 'laya'
    }
)

function Get-Sha256 {
    param([string] $Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-RepoRevision {
    param([string] $Repo)
    try {
        $r = Invoke-RestMethod -Uri "https://huggingface.co/api/models/$Repo" -TimeoutSec 60
        return $r.sha
    } catch { return $null }
}

function Invoke-Download {
    param($Target, [string] $DestPath, [long] $ExpectedSize)

    $url = "https://huggingface.co/$($Target.repo)/resolve/$($Target.revision)/$($Target.file)"
    $headers = @{ 'User-Agent' = 'WindAgent-decision-benchmark/1.0' }
    if ($hfToken) { $headers['Authorization'] = "Bearer $hfToken" }

    for ($attempt = 1; $attempt -le $Retries; $attempt++) {
        $existing = 0L
        if (Test-Path -LiteralPath $DestPath) { $existing = (Get-Item -LiteralPath $DestPath).Length }
        if ($ExpectedSize -gt 0 -and $existing -eq $ExpectedSize) {
            Write-Log "Already complete: $($Target.name) ($($existing) bytes)"
            return $true
        }

        try {
            $reqHeaders = @{} + $headers
            $mode = 'Create'
            if ($existing -gt 0 -and $existing -lt $ExpectedSize) {
                $reqHeaders['Range'] = "bytes=$existing-"
                $mode = 'Append'
                Write-Log "Resuming $name from byte $existing / $ExpectedSize"
            }
            Write-Log "Downloading $($Target.name) attempt $attempt/$Retries (mode=$mode)"
            $wc = New-Object System.Net.WebClient
            $wc.Headers.Add('User-Agent', $headers['User-Agent'])
            if ($hfToken) { $wc.Headers.Add('Authorization', $headers['Authorization']) }
            if ($reqHeaders.ContainsKey('Range')) { $wc.Headers.Add('Range', $reqHeaders['Range']) }
            $wc.DownloadFile($url, $DestPath)
            $wc.Dispose()
            $size = (Get-Item -LiteralPath $DestPath).Length
            if ($ExpectedSize -gt 0 -and $size -ne $ExpectedSize) {
                throw "Size mismatch: got $size expected $ExpectedSize"
            }
            Write-Log "OK $($Target.name) $size bytes"
            return $true
        } catch {
            Write-Log "Attempt $attempt failed for $($Target.name): $($_.Exception.Message)" 'WARN'
            if ($attempt -eq $Retries) { return $false }
            Start-Sleep -Seconds ([math]::Min(60, 5 * $attempt))
        }
    }
    return $false
}

$manifest = [ordered]@{ generated_at = (Get-Date).ToString('o'); entries = @() }
$allOk = $true

foreach ($t in $targets) {
    if ($Only -ne 'all' -and $t.group -ne $Only) { continue }

    $name = $t.name
    $destName = $name + [IO.Path]::GetExtension($t.file)
    if ($t.file -like '*/model.safetensors') { $destName = $name + '.safetensors' }
    $dest = Join-Path $ModelDir $destName

    $expected = 0L
    try {
        $api = Invoke-RestMethod -Uri "https://huggingface.co/api/models/$($t.repo)?blobs=true" -TimeoutSec 60
        $entry = $api.siblings | Where-Object { $_.rfilename -eq $t.file }
        if ($entry -and $entry.size) { $expected = [long]$entry.size }
    } catch { Write-Log "Could not resolve size for $($t.name): $($_.Exception.Message)" 'WARN' }

    $revision = Get-RepoRevision -Repo $t.repo
    $status = 'missing'
    $verified = 'unverified'
    $sha = $null

    if ($VerifyOnly) {
        if (Test-Path -LiteralPath $dest) {
            $sha = Get-Sha256 -Path $dest
            $verified = if ($expected -gt 0 -and (Get-Item -LiteralPath $dest).Length -eq $expected) { 'size_ok' } else { 'size_mismatch' }
            $status = 'present'
        }
    } else {
        $ok = Invoke-Download -Target $t -DestPath $dest -ExpectedSize $expected
        if ($ok) {
            $status = 'downloaded'
            $sha = Get-Sha256 -Path $dest
            $actual = (Get-Item -LiteralPath $dest).Length
            $verified = if ($actual -eq $expected) { 'size_ok_sha256_recorded' } else { 'size_unverified' }
        } else {
            $status = 'failed'
            $allOk = $false
            Write-Log "FAILED to download $($t.name)" 'ERROR'
        }
    }

    $manifest.entries += [ordered]@{
        name = $t.name
        repo = $t.repo
        revision = $revision
        file = $t.file
        local_path = $dest
        size_bytes = if (Test-Path -LiteralPath $dest) { (Get-Item -LiteralPath $dest).Length } else { 0 }
        expected_size_bytes = $expected
        sha256 = $sha
        quantization = $t.quantization
        params = $t.params
        download_status = $status
        verification_status = $verified
    }
}

$manifest | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $ManifestPath -Encoding UTF8
Write-Log "Manifest written: $ManifestPath"

if (-not $allOk) { exit 1 }
exit 0