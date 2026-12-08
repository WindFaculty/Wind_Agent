[CmdletBinding()]
param([Parameter(Mandatory)][string]$Exe)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$appPath = (Resolve-Path -LiteralPath $Exe).Path
$app = Start-Process -FilePath $appPath -WorkingDirectory (Split-Path $appPath) -PassThru
$descendants = [System.Windows.Automation.TreeScope]::Descendants

function Wait-For($Description, [scriptblock]$Check) {
    $deadline = [DateTime]::UtcNow.AddSeconds(25)
    do {
        $app.Refresh()
        if ($app.HasExited) { throw "Desktop exited with code $($app.ExitCode)." }
        if ($app.MainWindowHandle -ne [IntPtr]::Zero) {
            $window = [System.Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
            try {
                $value = & $Check $window
                if ($value) { return $value }
            } catch [System.Windows.Automation.ElementNotAvailableException] {}
        }
        Start-Sleep -Milliseconds 80
    } while ([DateTime]::UtcNow -lt $deadline)
    $visible = $window.FindAll($descendants, [System.Windows.Automation.Condition]::TrueCondition) |
        ForEach-Object { $_.Current.Name } | Where-Object { $_ } | Select-Object -Unique
    throw "Timeout waiting for $Description. Observed: $($visible -join ' / ')"
}

function Find-Control($Name) {
    Wait-For $Name {
        param($window)
        $condition = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::NameProperty, $Name)
        foreach ($control in $window.FindAll($descendants, $condition)) {
            if ($control.Current.IsEnabled -and $control.Current.ControlType.ProgrammaticName -in 'ControlType.Edit', 'ControlType.Button') {
                return $control
            }
        }
    }
}

function Click-Control($Name) {
    (Find-Control $Name).GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Wait-Text($Pattern) {
    Wait-For $Pattern {
        param($window)
        $nodes = $window.FindAll($descendants, [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($node in $nodes) {
            if ($node.Current.Name -match $Pattern) { return $node.Current.Name }
        }
    }
}

function Start-Goal($Text) {
    $inputControl = Find-Control 'Goal prompt'
    $inputControl.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($Text)
    Click-Control 'Start task'
}

try {
    $null = Find-Control 'Start task'
    $marker = 'g2-ui-' + [guid]::NewGuid().ToString('N')
    Start-Goal $marker
    $completed = Wait-Text '^Completed$'
    $null = Wait-Text ([regex]::Escape("Goal accepted: $marker"))
    "PASS start and stream: $completed"

    Start-Goal '[simulate:slow:10000]'
    $null = Wait-Text '^Running$'
    Click-Control 'Cancel task'
    $cancelled = Wait-Text '^Cancelled$'
    "PASS cancel: $cancelled"

    $name = "$marker.txt"
    Start-Goal "[tool:write $name|g2-ui-verified]"
    $null = Find-Control 'Allow once'
    $target = Join-Path $env:LOCALAPPDATA "io.windagent.v2\data\workspaces\default\$name"
    if (Test-Path -LiteralPath $target) { throw 'Unexpected write before approval.' }
    Click-Control 'Allow once'
    $approved = Wait-Text '^Completed$'
    if ([IO.File]::ReadAllText($target) -ne 'g2-ui-verified') { throw 'Approved write mismatch.' }
    [IO.File]::Delete($target)
    "PASS explicit approval and file content: $approved ($name)"
} finally {
    if (-not $app.HasExited) {
        $null = $app.CloseMainWindow()
        if (-not $app.WaitForExit(5000)) { $app.Kill() }
    }
    $app.Dispose()
}
