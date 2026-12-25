[CmdletBinding(DefaultParameterSetName = 'Packaged')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Install')][string]$Installer,
    [Parameter(ParameterSetName = 'Packaged')][string]$Exe,
    [Parameter(Mandatory, ParameterSetName = 'Observe')][int]$ObservePid,
    [ValidateSet('production', 'dev')][string]$Profile = 'production',
    [ValidateRange(1, 30)][int]$Cycles = 10,
    [string]$ExpectedText,
    [string]$ExpectedError,
    [switch]$Retest
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root = Split-Path -Parent $PSScriptRoot
$config = Get-Content -Raw -LiteralPath (Join-Path $root 'apps\desktop\src-tauri\tauri.conf.json') | ConvertFrom-Json
$version = $config.version
$identity = if ($Profile -eq 'dev') { 'io.windagent.v2.dev' } else { 'io.windagent.v2' }
$log = Join-Path $env:LOCALAPPDATA "$identity\logs\windagent.jsonl"

function Wait-Until($Condition, [string]$Description, [int]$Seconds = 15) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        $result = & $Condition
        if ($result) { return $result }
        Start-Sleep -Milliseconds 150
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out waiting for $Description."
}

function Get-ReadyWindow($App) {
    Wait-Until {
        $App.Refresh()
        if ($App.HasExited) { throw "Desktop exited early with code $($App.ExitCode)." }
        $handle = $App.MainWindowHandle
        if ($handle -eq [IntPtr]::Zero) { return }
        try {
            $window = [Windows.Automation.AutomationElement]::FromHandle($handle)
            $nodes = $window.FindAll(
                [Windows.Automation.TreeScope]::Descendants,
                [Windows.Automation.Condition]::TrueCondition
            )
            $names = @($nodes | ForEach-Object { $_.Current.Name } | Where-Object { $_ })
        } catch [Windows.Automation.ElementNotAvailableException] { return }
        $ready = @($names | Where-Object { $_ -eq 'READY' }).Count
        $build = if ($Profile -eq 'dev') { 'debug' } else { 'release' }
        if ($names -notcontains $Profile -or $names -notcontains "$version / $build") { return }
        if ($ExpectedText -and $names -notcontains $ExpectedText) { return }
        if ($ExpectedError) {
            if ($ready -ne 1 -or $names -notcontains 'DEGRADED' -or $names -notcontains $ExpectedError) { return }
        } elseif ($ready -ne 2 -or $names -notcontains $version -or
                  -not ($names | Where-Object { $_ -match '^\d+ ms$' })) { return }
        [pscustomobject]@{ Names = $names; Window = $window }
    } 'live WebView status via Windows UI Automation'
}

function Get-ProbeChildren([int]$Parent) {
    Get-CimInstance Win32_Process -Filter "Name = 'windagent-runtime-host.exe' AND ParentProcessId = $Parent"
}

function Get-Events([int]$Tail = 20) {
    if (Test-Path -LiteralPath $log) {
        Get-Content -LiteralPath $log -Tail $Tail -ErrorAction SilentlyContinue | ForEach-Object {
            ConvertFrom-Json -InputObject $_ -ErrorAction SilentlyContinue
        }
    }
}

function Invoke-HealthButton($App, $Status) {
    $property = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, 'Check health'
    )
    $control = $Status.Window.FindFirst([Windows.Automation.TreeScope]::Descendants, $property)
    $ids = @(Get-Events | ForEach-Object { $_.fields.correlation_id })
    $control.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    $event = Wait-Until {
        Get-Events | Where-Object {
            $_.fields.event -eq 'probe_ready' -and $_.fields.correlation_id -notin $ids
        } | Select-Object -Last 1
    } 'a new correlated probe health response after clicking Check health'
    $null = Get-ReadyWindow $App
    "Health button produced correlation $($event.fields.correlation_id)"
}

if ($PSCmdlet.ParameterSetName -eq 'Observe') {
    $app = Get-Process -Id $ObservePid
    $status = Get-ReadyWindow $app
    [pscustomobject]@{ app_pid = $app.Id; ui = $status.Names } | ConvertTo-Json -Compress
    if ($Retest) { Invoke-HealthButton $app $status }
    exit 0
}

function Assert-NoDevServer {
    $listeners = [System.Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners()
    if ($listeners.Port -contains 1420) { throw 'Stop the dev server before the production smoke.' }
}

function Invoke-AppCycle([string]$Path, [string]$Label, [bool]$Click = $false) {
    Assert-NoDevServer
    $app = Start-Process -FilePath $Path -WorkingDirectory $env:TEMP -PassThru
    try {
        $status = Get-ReadyWindow $app
        $probes = @(Get-ProbeChildren $app.Id)
        if ($probes.Count -ne 1) { throw "Expected one runtime probe, saw $($probes.Count)." }
        $probe = $probes[0]
        if ($probe.ExecutablePath -ne (Join-Path (Split-Path -Parent $Path) 'windagent-runtime-host.exe')) {
            throw 'Probe executable did not come from the application directory.'
        }
        if ($Click) { Invoke-HealthButton $app $status }
        if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(5000)) {
            throw 'Desktop did not close normally.'
        }
        $null = Wait-Until { @(Get-ProbeChildren $app.Id).Count -eq 0 } 'the probe to exit' 5
        $events = @(Get-Events)
        $stop = $events | Where-Object {
            $_.fields.event -eq 'probe_stopped' -and $_.fields.probe_pid -eq $probe.ProcessId
        } | Select-Object -Last 1
        if (-not $stop.fields.graceful) { throw 'Probe shutdown was not graceful.' }
        $start = $events | Where-Object {
            $_.fields.event -eq 'app_started' -and $_.fields.app_pid -eq $app.Id
        } | Select-Object -Last 1
        if (-not $start) { throw 'App startup event is missing.' }
        if (@($events | Where-Object { $_.timestamp -ge $start.timestamp -and $_.level -in 'WARN', 'ERROR' }).Count) {
            throw 'Unexpected warnings or errors during this launch.'
        }
        [pscustomobject]@{
            cycle = $Label
            app_pid = $app.Id
            probe_pid = $probe.ProcessId
            graceful = $stop.fields.graceful
            stop_correlation = $stop.fields.correlation_id
            ui = $status.Names
        } | ConvertTo-Json -Compress
    } finally {
        if (-not $app.HasExited) {
            $null = $app.CloseMainWindow()
            if (-not $app.WaitForExit(3000)) { $app.Kill() }
        }
        $app.Dispose()
    }
}

if ($Profile -ne 'production' -or $ExpectedError) { throw 'Use -ObservePid for Dev and fault expectations.' }
Assert-NoDevServer
'Verified no listener on development port 1420'
$installDir = $null
if ($Installer) {
    $installerPath = (Resolve-Path -LiteralPath $Installer).ProviderPath
    $uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$($config.productName)"
    $startMenu = Join-Path ([Environment]::GetFolderPath('Programs')) "$($config.productName).lnk"
    $desktopLink = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) "$($config.productName).lnk"
    if ((Test-Path -LiteralPath $uninstallKey) -or (Test-Path -LiteralPath $startMenu) -or
        (Test-Path -LiteralPath $desktopLink)) {
        throw 'WindAgent V2 installation or shortcuts already exist. Use a clean Windows test account.'
    }
    $installDir = Join-Path $env:TEMP ("windagent-g0-installed-" + [guid]::NewGuid())
    $hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash
    "Installer SHA256 $hash"
}

try {
    if ($installDir) {
        $install = Start-Process -FilePath $installerPath -ArgumentList "/S /D=$installDir" -WindowStyle Hidden -Wait -PassThru
        if ($install.ExitCode -ne 0) { throw "Installer exited with $($install.ExitCode)." }
        $Exe = Join-Path $installDir 'windagent-desktop.exe'
        $uninstaller = Join-Path $installDir 'uninstall.exe'
        if (-not (Test-Path -LiteralPath $uninstallKey)) { throw 'Installer registration was not created.' }
        if (-not (Test-Path -LiteralPath $startMenu)) { throw 'Installer did not create a Start Menu shortcut.' }
        $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($startMenu)
        if ($shortcut.TargetPath -ne $Exe) { throw 'Start Menu shortcut targets another executable.' }
        "Install exit $($install.ExitCode), Start Menu shortcut targets the installed exe"
    }
    if (-not $Exe) { $Exe = Join-Path $root 'target\x86_64-pc-windows-msvc\release\windagent-desktop.exe' }
    $resolvedExe = (Resolve-Path -LiteralPath $Exe).ProviderPath
    1..$Cycles | ForEach-Object { Invoke-AppCycle $resolvedExe "$_" ($_ -eq 1) }
    $null = Wait-Until { -not (Get-Process windagent-desktop, windagent-runtime-host, windagent-code-service, windagent-vm-service, windagent-desktop-service, windagent-gateway-service -ErrorAction SilentlyContinue) } 'a cold process state'
    Start-Sleep -Seconds 3
    Invoke-AppCycle $resolvedExe 'cold'
} finally {
    if ($installDir -and (Test-Path -LiteralPath $uninstaller)) {
        $sentinel = Join-Path $env:TEMP ("windagent-g0-sentinel-" + [guid]::NewGuid())
        Set-Content -LiteralPath $sentinel -Value 'outside installation'
        try {
            $sentinelHash = (Get-FileHash -LiteralPath $sentinel).Hash
            $logHash = (Get-FileHash -LiteralPath $log -ErrorAction SilentlyContinue).Hash
            $removed = Start-Process -FilePath $uninstaller -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru
            if ($removed.ExitCode -ne 0) { throw "Uninstaller exited with $($removed.ExitCode)." }
            $null = Wait-Until { -not (Test-Path -LiteralPath $Exe) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-runtime-host.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-code-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-vm-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-desktop-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-gateway-service.exe')) -and
                -not (Test-Path -LiteralPath $uninstaller) -and -not (Test-Path -LiteralPath $uninstallKey) -and
                -not (Test-Path -LiteralPath $startMenu)
            } 'installer files and registration to be removed'
            if ((Get-FileHash -LiteralPath $sentinel).Hash -ne $sentinelHash -or
                ($logHash -and (Get-FileHash -LiteralPath $log).Hash -ne $logHash)) {
                throw 'Uninstall changed data outside the installation directory.'
            }
            "Uninstall exit $($removed.ExitCode), outside sentinel and production log preserved"
        } finally {
            Remove-Item -LiteralPath $sentinel
        }
    }
}
