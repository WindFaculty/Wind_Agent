$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $probeChild = Start-Process -FilePath (Resolve-Path './mock-unity/2021.3.42f1/Editor/Unity.exe').Path -ArgumentList large -WindowStyle Hidden -Wait -PassThru -RedirectStandardOutput (Join-Path $PSScriptRoot 'unity_direct_stdout.log') -RedirectStandardError (Join-Path $PSScriptRoot 'unity_direct_stderr.log')
    $timer.Stop()
    $message = 'direct_large elapsed_ms=' + $timer.ElapsedMilliseconds + ' exit=' + $probeChild.ExitCode + ' stdout_bytes=' + (Get-Item unity_direct_stdout.log).Length + ' stderr_bytes=' + (Get-Item unity_direct_stderr.log).Length
    $message | Tee-Object -FilePath unity_direct_control.log
    if ($probeChild.ExitCode -ne 0) { throw 'direct child failed' }
    & './unity_pipe_probe.exe' | Tee-Object -FilePath unity_pipe_probe.log
    exit $LASTEXITCODE
}
finally { Pop-Location }
