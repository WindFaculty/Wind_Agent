# Kiểm nhanh bản release: mở app, thấy năm trang, đóng về khay, mở lại, thoát hẳn.
# Mỗi lần chạy dùng một hồ sơ tạm nên không đụng dữ liệu của người dùng.
[CmdletBinding(DefaultParameterSetName = 'Packaged')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Install')][string]$Installer,
    [Parameter(ParameterSetName = 'Packaged')][string]$Exe,
    [ValidateRange(1, 30)][int]$Cycles = 3
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -Namespace Smoke -Name Native -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr w, IntPtr l);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
'@
$root = Split-Path -Parent $PSScriptRoot
$config = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $root 'apps\desktop\src-tauri\tauri.conf.json') | ConvertFrom-Json
$title = $config.app.windows[0].title
# Tên trang viết bằng mã ký tự vì Windows PowerShell 5.1 đọc tệp không BOM theo bảng mã của máy.
$pages = @("Th$([char]0x01B0) m$([char]0x1EE5)c", 'Agent', "Qu$([char]0x1EA3)n l$([char]0x00FD)", "M$([char]0x00E1)y $([char]0x1EA3)o", 'Gateway')
$trayClass = 'tray_icon_app'
$quitCommand = 1002 # Mục thứ ba của menu khay, xem tray.rs.

function Wait-Until($Condition, [string]$Description, [int]$Seconds = 20) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        $result = & $Condition
        if ($result) { return $result }
        Start-Sleep -Milliseconds 150
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out waiting for $Description."
}

function Find-Window([string]$Class, [string]$Title, [int]$OwnerPid) {
    $after = [IntPtr]::Zero
    $classArg = if ($Class) { $Class } else { [NullString]::Value }
    $titleArg = if ($Title) { $Title } else { [NullString]::Value }
    while (($after = [Smoke.Native]::FindWindowExW([IntPtr]::Zero, $after, $classArg, $titleArg)) -ne [IntPtr]::Zero) {
        $owner = [uint32]0
        $null = [Smoke.Native]::GetWindowThreadProcessId($after, [ref]$owner)
        if ($owner -eq $OwnerPid) { return $after }
    }
    return [IntPtr]::Zero
}

function Get-Hosts([int]$Parent) {
    @(Get-CimInstance Win32_Process -Filter "Name = 'windagent-runtime-host.exe' AND ParentProcessId = $Parent")
}

function Get-Services([int]$Parent) {
    @(Get-CimInstance Win32_Process -Filter "Name LIKE 'windagent-%-service.exe' AND ParentProcessId = $Parent")
}

function Wait-Pages($App) {
    Wait-Until {
        if ($App.HasExited) { throw "Desktop exited early with code $($App.ExitCode)." }
        $handle = Find-Window '' $title $App.Id
        if ($handle -eq [IntPtr]::Zero -or -not [Smoke.Native]::IsWindowVisible($handle)) { return }
        try {
            $names = @([Windows.Automation.AutomationElement]::FromHandle($handle).FindAll(
                [Windows.Automation.TreeScope]::Descendants,
                [Windows.Automation.Condition]::TrueCondition
            ) | ForEach-Object { $_.Current.Name })
        } catch [Windows.Automation.ElementNotAvailableException] { return }
        if (@($pages | Where-Object { $names -notcontains $_ }).Count) { return }
        $handle
    } 'the five pages in the window'
}

function Invoke-AppCycle([string]$Path, [string]$Label) {
    $profileRoot = Join-Path $env:TEMP ("windagent-smoke-" + [guid]::NewGuid())
    $null = New-Item -ItemType Directory -Path $profileRoot
    $env:WINDAGENT_PROFILE_ROOT = $profileRoot
    $app = Start-Process -FilePath $Path -WorkingDirectory $env:TEMP -PassThru
    try {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $window = Wait-Pages $app
        $ready = $clock.ElapsedMilliseconds
        $hosts = Wait-Until { Get-Hosts $app.Id } 'the runtime host'
        if (@($hosts).Count -ne 1) { throw "Expected one runtime host, saw $(@($hosts).Count)." }
        $expected = Join-Path (Split-Path -Parent $Path) 'windagent-runtime-host.exe'
        $hostPid = @($hosts)[0].ProcessId
        if (@($hosts)[0].ExecutablePath -ne $expected) { throw 'Runtime host did not come from the application directory.' }

        $null = [Smoke.Native]::PostMessageW($window, 0x10, [IntPtr]::Zero, [IntPtr]::Zero)
        $null = Wait-Until { -not [Smoke.Native]::IsWindowVisible($window) } 'the window to hide to the tray'
        if ($app.HasExited -or @(Get-Hosts $app.Id).Count -ne 1) { throw 'Closing the window must keep the app in the tray.' }

        $second = Start-Process -FilePath $Path -WorkingDirectory $env:TEMP -PassThru
        if (-not $second.WaitForExit(10000)) { $second.Kill(); throw 'A second launch must hand over and exit.' }
        $null = Wait-Pages $app

        $tray = Find-Window $trayClass '' $app.Id
        if ($tray -eq [IntPtr]::Zero) { throw 'Tray icon window is missing.' }
        $null = [Smoke.Native]::PostMessageW($tray, 0x111, [IntPtr]$quitCommand, [IntPtr]::Zero)
        if (-not $app.WaitForExit(15000)) { throw 'Desktop did not quit from the tray.' }
        if ($app.ExitCode -ne 0) { throw "Desktop quit with code $($app.ExitCode)." }
        $null = Wait-Until { @(Get-Hosts $app.Id).Count -eq 0 } 'the runtime host to exit' 5
        $null = Wait-Until { -not (Get-Services $hostPid | Where-Object Name -ne 'windagent-vm-service.exe') } 'the services of the host to exit' 5
        # Service máy ảo sống tách khỏi host, chỉ tự tắt sau một phút không có host và máy nào.
        $null = Wait-Until { -not (Get-Services $hostPid) } 'the machine service to exit' 90

        $log = Join-Path $profileRoot 'logs\windagent.jsonl'
        $events = @(Get-Content -LiteralPath $log -Encoding UTF8 | ForEach-Object { ConvertFrom-Json -InputObject $_ })
        if (-not ($events | Where-Object { $_.fields.event -eq 'app_started' })) { throw 'App startup event is missing.' }
        $bad = @($events | Where-Object { $_.level -in 'WARN', 'ERROR' })
        if ($bad.Count) { throw "Unexpected warnings or errors: $($bad | ConvertTo-Json -Compress -Depth 5)" }
        [pscustomobject]@{ cycle = $Label; app_pid = $app.Id; pages_ms = $ready; exit = $app.ExitCode } | ConvertTo-Json -Compress
    } finally {
        if (-not $app.HasExited) { $app.Kill(); $null = $app.WaitForExit(5000) }
        $app.Dispose()
        Remove-Item Env:WINDAGENT_PROFILE_ROOT
        # WebView2 còn giữ tệp thêm một lúc sau khi app thoát.
        $null = Wait-Until {
            Remove-Item -LiteralPath $profileRoot -Recurse -Force -ErrorAction SilentlyContinue
            -not (Test-Path -LiteralPath $profileRoot)
        } 'the temporary profile to be removed'
    }
}

# Mỗi định danh ứng dụng chỉ chạy một bản, nên app đang mở sẽ nhận luôn lần mở của bài thử.
if (Get-Process windagent-desktop -ErrorAction SilentlyContinue) { throw 'Quit the running Wind Agent first.' }

$installDir = $null
if ($Installer) {
    $installerPath = (Resolve-Path -LiteralPath $Installer).ProviderPath
    $uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$($config.productName)"
    $startMenu = Join-Path ([Environment]::GetFolderPath('Programs')) "$($config.productName).lnk"
    $desktopLink = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) "$($config.productName).lnk"
    if ((Test-Path -LiteralPath $uninstallKey) -or (Test-Path -LiteralPath $startMenu) -or
        (Test-Path -LiteralPath $desktopLink)) {
        throw "$($config.productName) is already installed. Use a clean Windows test account."
    }
    $installDir = Join-Path $env:TEMP ("windagent-smoke-installed-" + [guid]::NewGuid())
    "Installer SHA256 $((Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash)"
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
    1..$Cycles | ForEach-Object { Invoke-AppCycle $resolvedExe "$_" }
} finally {
    if ($installDir -and (Test-Path -LiteralPath $uninstaller)) {
        $sentinel = Join-Path $env:TEMP ("windagent-smoke-sentinel-" + [guid]::NewGuid())
        Set-Content -LiteralPath $sentinel -Value 'outside installation'
        try {
            $sentinelHash = (Get-FileHash -LiteralPath $sentinel).Hash
            $removed = Start-Process -FilePath $uninstaller -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru
            if ($removed.ExitCode -ne 0) { throw "Uninstaller exited with $($removed.ExitCode)." }
            $null = Wait-Until { -not (Test-Path -LiteralPath $Exe) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-runtime-host.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-code-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-vm-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-desktop-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'windagent-gateway-service.exe')) -and
                -not (Test-Path -LiteralPath (Join-Path $installDir 'vm')) -and
                -not (Test-Path -LiteralPath $uninstaller) -and -not (Test-Path -LiteralPath $uninstallKey) -and
                -not (Test-Path -LiteralPath $startMenu)
            } 'installer files and registration to be removed'
            if ((Get-FileHash -LiteralPath $sentinel).Hash -ne $sentinelHash) {
                throw 'Uninstall changed data outside the installation directory.'
            }
            "Uninstall exit $($removed.ExitCode), outside sentinel preserved"
        } finally {
            Remove-Item -LiteralPath $sentinel
        }
    }
}
