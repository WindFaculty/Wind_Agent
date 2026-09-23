param([string]$OutputDirectory)

$ErrorActionPreference = 'Stop'
if (-not $OutputDirectory) { throw 'OutputDirectory is required' }
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$probe = Join-Path $PSScriptRoot 'diagnose-appcontainer.ps1'
$serial = @()
for ($i = 0; $i -lt 2; $i++) {
    $serial += (& $probe | ConvertFrom-Json)
}
$serial | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $OutputDirectory 'serial.json')

$jobs = @(1..4 | ForEach-Object { Start-Job -FilePath $probe })
try {
    $parallel = @($jobs | Receive-Job -Wait -ErrorAction Stop | ConvertFrom-Json)
    $parallel | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $OutputDirectory 'parallel.json')
}
finally {
    $jobs | Remove-Job -Force
}

$name = 'WindAgent.Sandbox.Diagnostic.' + [DateTime]::UtcNow.ToString('yyyyMMddHHmmss')
& $probe -Name $name -CleanTestProfile |
    Set-Content -LiteralPath (Join-Path $OutputDirectory 'unique.json')
