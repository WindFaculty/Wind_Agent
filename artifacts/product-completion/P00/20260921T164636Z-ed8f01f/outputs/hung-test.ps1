# P00-A05 fixture: a deliberately hung "test" that also spawns a grandchild.
# Used to prove the runner reports TIMEOUT and cleans up the whole process tree.
$grandchild = Start-Process -FilePath 'powershell.exe' `
    -ArgumentList '-NoProfile', '-Command', 'Start-Sleep -Seconds 600' `
    -PassThru -WindowStyle Hidden
Write-Output "hung-test started pid=$PID grandchild=$($grandchild.Id)"
Start-Sleep -Seconds 600
