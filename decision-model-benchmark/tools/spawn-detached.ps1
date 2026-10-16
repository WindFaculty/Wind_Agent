<#
.SYNOPSIS
    Spawn a fully detached background process without breaking the calling shell.

.DESCRIPTION
    Why this exists (measured 2026-10-12 on this host):

    `Start-Process -RedirectStandardOutput ...` makes the child INHERIT the
    calling PowerShell's console/pipe handles.  The child never writes to them
    but keeps them open, so the parent shell's reader never sees EOF.  The
    `Bash` tool therefore reports "terminated command after exceeding timeout"
    even though the command printed all of its output and the parent had already
    finished.  Reproduced with a bare `Start-Process powershell -Command
    'Start-Sleep -Seconds 600' -RedirectStandardOutput <file> -WindowStyle Hidden`:
    output was complete, tool still timed out.

    `Invoke-CimMethod -ClassName Win32_Process -MethodName Create` launches the
    process through the WMI provider instead, so no handle is inherited from
    this shell.  Verified: spawn returned in <1s, the 900s child kept running,
    and the following shell invocations returned normally.

.EXAMPLE
    .\tools\spawn-detached.ps1 -File C:\path\to\llama-server.exe -ArgumentList @('-m','model.gguf') -LogDir .\logs
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $File,
    [string[]] $ArgumentList = @(),
    [string] $WorkingDirectory = (Get-Location).Path,
    [string] $LogDir = '.',
    [string] $Tag = 'proc',
    [switch] $Wait
)

$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Path $LogDir -Force | Out-Null
$stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')

# cmd.exe gives us detached stdio (/b keeps it off a new console) plus a clean
# argv round-trip, so quoting survives into the WMI command line.
$quoted = $ArgumentList | ForEach-Object {
    if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
}
$inner = "`"$File`" $($quoted -join ' ')"

$inner = $inner -replace '&', '^&'
$inner = $inner -replace '\|', '^|'
$inner = $inner -replace '>', '^>'
$inner = $inner -replace '<', '^<'

$cmdLine = "cmd.exe /c start `"`" /b $inner > `"$LogDir\$Tag-$stamp.out`" 2> `"$LogDir\$Tag-$stamp.err`""

$result = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine     = $cmdLine
    CurrentDirectory = $WorkingDirectory
}

if ($result.ReturnValue -ne 0) {
    throw "Win32_Process.Create failed with ReturnValue $($result.ReturnValue)"
}

$pid_ = $result.ProcessId
Write-Output "spawned pid=$pid_ tag=$Tag stdout=$LogDir\$Tag-$stamp.out stderr=$LogDir\$Tag-$stamp.err"

if ($Wait) {
    $deadline = (Get-Date).AddMinutes(60)
    while ((Get-Date) -lt $deadline) {
        try {
            $p = Get-Process -Id $pid_ -ErrorAction Stop
        } catch {
            Write-Output "exited pid=$pid_ after $([int]((Get-Date) - $deadline.AddMinutes(-60)).TotalSeconds)s"
            break
        }
        Start-Sleep -Seconds 2
    }
}