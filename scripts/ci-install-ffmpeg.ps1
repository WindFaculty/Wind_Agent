$ErrorActionPreference = 'Stop'

$version = '8.1.2'
$archive = Join-Path $env:RUNNER_TEMP "ffmpeg-$version-full_build.zip"
$destination = Join-Path $env:RUNNER_TEMP "wind-ffmpeg-$version"
$url = "https://github.com/GyanD/codexffmpeg/releases/download/$version/ffmpeg-$version-full_build.zip"
$expectedSha256 = 'B8CDEFAB5F50590A076C27C2B56B0294A0E6154FADED28BA1BA05EBC4F801F57'

Invoke-WebRequest -Uri $url -OutFile $archive
$actualSha256 = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
if ($actualSha256 -ne $expectedSha256) {
    throw "FFmpeg archive SHA-256 mismatch: $actualSha256"
}

Expand-Archive -LiteralPath $archive -DestinationPath $destination
$bin = Join-Path $destination "ffmpeg-$version-full_build\bin"
foreach ($tool in @('ffmpeg', 'ffprobe')) {
    $executable = Join-Path $bin "$tool.exe"
    if (-not (Test-Path -LiteralPath $executable)) {
        throw "Missing $executable"
    }
    $banner = & $executable -version
    if ($LASTEXITCODE -ne 0 -or $banner[0] -notmatch "^$tool version $([regex]::Escape($version))") {
        throw "Unexpected $tool version: $($banner[0])"
    }
}
$bin | Out-File -FilePath $env:GITHUB_PATH -Encoding utf8 -Append
